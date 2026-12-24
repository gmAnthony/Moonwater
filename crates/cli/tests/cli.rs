//! Native end-to-end integration tests for the `moonwater` CLI binary.

#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

#[test]
fn list_and_describe_emit_valid_machine_readable_json() {
    let list_out = moonwater_bin().args(["list", "--json"]).output().unwrap();
    assert!(list_out.status.success());
    let parsed = parse_json(std::str::from_utf8(&list_out.stdout).unwrap()).unwrap();
    let arr = parsed.as_array().unwrap();
    assert_eq!(arr.len(), 42);

    let desc_out = moonwater_bin()
        .args(["describe", "moonwater.seq-filter@1.0.0", "--json"])
        .output()
        .unwrap();
    assert!(desc_out.status.success());
    let desc = parse_json(std::str::from_utf8(&desc_out.stdout).unwrap()).unwrap();
    assert_eq!(
        desc.as_object()
            .unwrap()
            .get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("ref"))
            .and_then(JsonValue::as_object)
            .and_then(|r| r.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.seq-filter")
    );
}

#[test]
fn run_executes_tool_with_json_config_and_returns_structured_errors() {
    // Valid FASTA run via stdin (seq-stats)
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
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
        .write_all(b">a\nGGCC\n>b\nAT\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let stats = parse_json(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert_eq!(
        stats.as_object().unwrap().get("n50"),
        Some(&JsonValue::Int(4))
    );

    // seq-detect on gzip bytes
    let mut det_child = moonwater_bin()
        .args(["run", "moonwater.seq-detect", "--config", "{}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    det_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"\x1f\x8b\x08\x00")
        .unwrap();
    let det_out = det_child.wait_with_output().unwrap();
    assert!(det_out.status.success());
    assert_eq!(
        std::str::from_utf8(&det_out.stdout).unwrap().trim(),
        r#"{"bytesInspected":2,"compression":"gzip","format":"compressed","leadingEmptyLines":0}"#
    );

    // seq-qual on Phred+33 FASTQ
    let mut qual_child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-qual",
            "--config",
            r#"{"encoding":"phred33"}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    qual_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"@r1\nACGT\n+\n!5?I\n")
        .unwrap();
    let qual_out = qual_child.wait_with_output().unwrap();
    assert!(qual_out.status.success());
    assert_eq!(
        std::str::from_utf8(&qual_out.stdout).unwrap().trim(),
        r#"{"emptyRecordCount":0,"encoding":"phred33","maxQ":40,"medianQ":20,"minQ":0,"q20Bases":3,"q30Bases":2,"qHistogram":[{"count":1,"q":0},{"count":1,"q":20},{"count":1,"q":30},{"count":1,"q":40}],"recordCount":1,"sumQ":90,"totalBases":4}"#
    );

    // seq-kmer on DNA FASTA with canonical=true
    let mut kmer_child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-kmer",
            "--config",
            r#"{"format":"fasta","alphabet":"dna","k":3,"canonical":true,"ambiguousBasePolicy":"skip","minCount":1}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    kmer_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b">c1\nACGTnTTT\n>c2\naaa\n")
        .unwrap();
    let kmer_out = kmer_child.wait_with_output().unwrap();
    assert!(kmer_out.status.success());
    assert_eq!(
        std::str::from_utf8(&kmer_out.stdout).unwrap().trim(),
        r#"{"alphabet":"dna","canonical":true,"distinctKmers":2,"emittedKmers":2,"k":3,"kmers":[{"count":2,"kmer":"AAA"},{"count":2,"kmer":"ACG"}],"minCount":1,"recordCount":2,"skippedBases":1,"totalKmers":4}"#
    );

    // seq-revcomp on DNA FASTQ (reverses sequence & quality)
    let mut rc_child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-revcomp",
            "--config",
            r#"{"format":"fastq","alphabet":"dna","unknownBytePolicy":"reject","lineWidth":0}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rc_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"@r1\nAACGt\n+\n!#$%&\n")
        .unwrap();
    let rc_out = rc_child.wait_with_output().unwrap();
    assert!(rc_out.status.success());
    assert_eq!(rc_out.stdout, b"@r1\naCGTT\n+\n&%$#!\n");

    // seq-revcomp rejecting U in DNA -> exit code 2 with `invalid_alphabet_byte`
    let mut rc_bad = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-revcomp",
            "--config",
            r#"{"format":"fasta","alphabet":"dna","unknownBytePolicy":"reject","lineWidth":0}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rc_bad
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b">rna\nAUGC\n")
        .unwrap();
    let rc_bad_out = rc_bad.wait_with_output().unwrap();
    assert_eq!(rc_bad_out.status.code(), Some(2));
    let rc_err = parse_json(std::str::from_utf8(&rc_bad_out.stderr).unwrap()).unwrap();
    assert_eq!(
        rc_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("invalid_alphabet_byte")
    );

    // Invalid config -> exit code 3 with structured JSON error on stderr
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"bam"}"#,
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
    let err = parse_json(std::str::from_utf8(&bad_cfg.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("invalid_config")
    );

    // Malformed FASTQ -> exit code 2 with structured JSON error including line & record
    let mut bad_in = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fastq"}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    bad_in
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"@r1\nACGT\n+\n!!\n")
        .unwrap();
    let out = bad_in.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&out.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("length_mismatch")
    );
    assert_eq!(obj.get("line"), Some(&JsonValue::Int(4)));
    assert_eq!(obj.get("record"), Some(&JsonValue::Int(0)));
}

#[test]
fn check_recipe_and_run_recipe_execute_multi_step_recipes_in_process() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let fixture_path = repo_root.join("crates/seq-filter/fixtures/contigs.fa");

    for (recipe_file, expected_steps, expected_out) in [
        (
            "recipes/filter-and-stats.json",
            2usize,
            r#"{"baseCounts":{"a":4,"c":5,"g":5,"n":0,"other":0,"t":4,"u":0},"calledBases":18,"emptyRecordCount":0,"gcBases":10,"l50":1,"maxLength":10,"minLength":8,"n50":10,"recordCount":2,"totalBases":18}"#,
        ),
        (
            "recipes/filter-revcomp-stats.json",
            3usize,
            r#"{"baseCounts":{"a":4,"c":5,"g":5,"n":0,"other":0,"t":4,"u":0},"calledBases":18,"emptyRecordCount":0,"gcBases":10,"l50":1,"maxLength":10,"minLength":8,"n50":10,"recordCount":2,"totalBases":18}"#,
        ),
        (
            "recipes/filter-and-kmer.json",
            2usize,
            r#"{"alphabet":"dna","canonical":true,"distinctKmers":6,"emittedKmers":4,"k":4,"kmers":[{"count":2,"kmer":"ACGT"},{"count":2,"kmer":"CGTA"},{"count":2,"kmer":"CTAG"},{"count":4,"kmer":"GCTA"}],"minCount":2,"recordCount":2,"skippedBases":0,"totalKmers":12}"#,
        ),
    ] {
        let recipe_path = repo_root.join(recipe_file);
        let check_out = moonwater_bin()
            .args(["check-recipe", recipe_path.to_str().unwrap(), "--json"])
            .output()
            .unwrap();
        assert!(check_out.status.success());
        let check_json = parse_json(std::str::from_utf8(&check_out.stdout).unwrap()).unwrap();
        let obj = check_json.as_object().unwrap();
        assert_eq!(
            obj.get("composition").and_then(JsonValue::as_str),
            Some("compatible")
        );
        assert_eq!(
            obj.get("steps")
                .and_then(JsonValue::as_array)
                .unwrap()
                .len(),
            expected_steps
        );

        let run_out = moonwater_bin()
            .args([
                "run-recipe",
                recipe_path.to_str().unwrap(),
                "--input",
                fixture_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(run_out.status.success());
        assert_eq!(
            std::str::from_utf8(&run_out.stdout).unwrap().trim(),
            expected_out
        );
    }
}

#[test]
fn copy_writes_self_contained_source_bundle_and_refuses_overwrite_without_force() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dest = std::env::temp_dir().join(format!("moonwater-copy-test-{stamp}"));

    let first = moonwater_bin()
        .args([
            "copy",
            "moonwater.seq-stats",
            "--to",
            dest.to_str().unwrap(),
            "--with-seqio",
            "--with-tests",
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
    let files = payload
        .as_object()
        .unwrap()
        .get("files")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert!(files.len() >= 11);
    assert!(dest.join("seq_stats.rs").exists());
    assert!(dest.join("seqio/src/lib.rs").exists());
    assert!(dest.join("tests/seq_stats_conformance.rs").exists());

    // Second copy without --force must fail with exit code 3.
    let second = moonwater_bin()
        .args([
            "copy",
            "moonwater.seq-stats",
            "--to",
            dest.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(3));

    // Copying seq-detect omits seqio even if --with-seqio is passed (std-only tool).
    let detect_dest = std::env::temp_dir().join(format!("moonwater-copy-detect-{stamp}"));
    let detect_copy = moonwater_bin()
        .args([
            "copy",
            "moonwater.seq-detect",
            "--to",
            detect_dest.to_str().unwrap(),
            "--with-seqio",
            "--with-tests",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(detect_copy.status.success());
    assert!(detect_dest.join("seq_detect.rs").exists());
    assert!(detect_dest.join("tests/seq_detect_conformance.rs").exists());
    assert!(!detect_dest.join("seqio").exists());

    // Cleanup temp dirs.
    let _ = std::fs::remove_dir_all(&dest);
    let _ = std::fs::remove_dir_all(&detect_dest);
}

#[test]
fn bed_tools_recipe_limits_and_copy_with_bedio() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let bed_fixture = repo_root.join("crates/bed-merge/fixtures/unsorted.bed");

    // bed-merge via moonwater run
    let merge_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-merge",
            "--config",
            r#"{"distance":5}"#,
            "--input",
            bed_fixture.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(merge_out.status.success());
    assert_eq!(
        std::str::from_utf8(&merge_out.stdout).unwrap(),
        "chr1\t10\t40\nchr10\t5\t15\nchr2\t50\t100\n"
    );

    // bed-stats via moonwater run
    let stats_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-stats",
            "--config",
            "{}",
            "--input",
            bed_fixture.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(stats_out.status.success());
    assert_eq!(
        std::str::from_utf8(&stats_out.stdout).unwrap().trim(),
        r#"{"chromCount":3,"chromosomes":[{"chrom":"chr1","intervalCount":4,"mergedBases":25,"mergedIntervalCount":2,"totalBases":28},{"chrom":"chr10","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10},{"chrom":"chr2","intervalCount":2,"mergedBases":45,"mergedIntervalCount":2,"totalBases":45}],"intervalCount":7,"maxLength":30,"medianLength":10,"mergedBases":80,"mergedIntervalCount":5,"minLength":3,"totalBases":83}"#
    );

    // --max-records limit -> exit code 4 with too_many_records
    let limited = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-stats",
            "--config",
            "{}",
            "--max-records",
            "2",
            "--input",
            bed_fixture.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(limited.status.code(), Some(4));
    let lim_err = parse_json(std::str::from_utf8(&limited.stderr).unwrap()).unwrap();
    assert_eq!(
        lim_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("too_many_records")
    );

    // check-recipe + run-recipe on recipes/bed-merge-and-stats.json
    let recipe_path = repo_root.join("recipes/bed-merge-and-stats.json");
    let check_out = moonwater_bin()
        .args(["check-recipe", recipe_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(check_out.status.success());

    let run_out = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input",
            bed_fixture.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(run_out.status.success());
    assert_eq!(
        std::str::from_utf8(&run_out.stdout).unwrap().trim(),
        r#"{"chromCount":3,"chromosomes":[{"chrom":"chr1","intervalCount":2,"mergedBases":25,"mergedIntervalCount":2,"totalBases":25},{"chrom":"chr10","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10},{"chrom":"chr2","intervalCount":2,"mergedBases":45,"mergedIntervalCount":2,"totalBases":45}],"intervalCount":5,"maxLength":30,"medianLength":15,"mergedBases":80,"mergedIntervalCount":5,"minLength":10,"totalBases":80}"#
    );

    // copy moonwater.bed-merge --with-bedio --with-tests
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dest = std::env::temp_dir().join(format!("moonwater-copy-bed-{stamp}"));
    let copy_out = moonwater_bin()
        .args([
            "copy",
            "moonwater.bed-merge",
            "--to",
            dest.to_str().unwrap(),
            "--with-bedio",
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
    assert!(dest.join("bed_merge.rs").exists());
    assert!(dest.join("bedio/src/lib.rs").exists());
    assert!(dest.join("tests/bed_merge_conformance.rs").exists());
    assert!(!dest.join("seqio").exists());
    let _ = std::fs::remove_dir_all(&dest);
}

#[test]
fn gzip_decompress_via_cli_and_bomb_limit() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let sample_gz = root.join("crates/gzip-decompress/fixtures/sample.fa.gz");
    let expected_fa =
        std::fs::read(root.join("crates/gzip-decompress/fixtures/expected-sample.fa")).unwrap();

    let ok = moonwater_bin()
        .args([
            "run",
            "moonwater.gzip-decompress",
            "--config",
            "{}",
            "--input",
            sample_gz.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(ok.stdout, expected_fa);

    let bgzf_gz = root.join("crates/gzip-decompress/fixtures/bgzf-multi.bed.gz");
    let expected_bed =
        std::fs::read(root.join("crates/gzip-decompress/fixtures/expected-bgzf-multi.bed"))
            .unwrap();
    let bgzf_ok = moonwater_bin()
        .args([
            "run",
            "moonwater.gzip-decompress",
            "--config",
            "{}",
            "--input",
            bgzf_gz.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        bgzf_ok.status.success(),
        "{}",
        String::from_utf8_lossy(&bgzf_ok.stderr)
    );
    assert_eq!(bgzf_ok.stdout, expected_bed);

    // Output byte limit -> exit code 4
    let limited = moonwater_bin()
        .args([
            "run",
            "moonwater.gzip-decompress",
            "--config",
            "{}",
            "--max-output-bytes",
            "10",
            "--input",
            sample_gz.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(limited.status.code(), Some(4));
    let err = parse_json(std::str::from_utf8(&limited.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("output_too_large")
    );
}

#[test]
fn vcf_stats_via_cli_limits_and_structured_errors() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let sample_vcf = root.join("crates/vcf-stats/fixtures/sample.vcf");
    let expected_sample =
        std::fs::read_to_string(root.join("crates/vcf-stats/fixtures/expected-sample.json"))
            .unwrap();
    let header_only_vcf = root.join("crates/vcf-stats/fixtures/header-only.vcf");
    let expected_header_only =
        std::fs::read_to_string(root.join("crates/vcf-stats/fixtures/expected-header-only.json"))
            .unwrap();
    let pos_zero_vcf = root.join("crates/vcf-stats/fixtures/invalid-pos-zero.vcf");

    // Sample VCF via moonwater run
    let ok = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-stats",
            "--config",
            "{}",
            "--input",
            sample_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&ok.stdout).unwrap().trim(),
        expected_sample.trim()
    );

    // Header-only VCF preserves sampleCount
    let hdr_only = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-stats",
            "--config",
            "{}",
            "--input",
            header_only_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        hdr_only.status.success(),
        "{}",
        String::from_utf8_lossy(&hdr_only.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&hdr_only.stdout).unwrap().trim(),
        expected_header_only.trim()
    );

    // --max-records limit -> exit code 4 with too_many_records
    let limited = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-stats",
            "--config",
            "{}",
            "--max-records",
            "2",
            "--input",
            sample_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(limited.status.code(), Some(4));
    let lim_err = parse_json(std::str::from_utf8(&limited.stderr).unwrap()).unwrap();
    assert_eq!(
        lim_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("too_many_records")
    );

    // Invalid POS=0 -> exit code 2 with invalid_pos + line/record metadata
    let bad = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-stats",
            "--config",
            "{}",
            "--input",
            pos_zero_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    let bad_err = parse_json(std::str::from_utf8(&bad.stderr).unwrap()).unwrap();
    let bad_obj = bad_err.as_object().unwrap();
    assert_eq!(
        bad_obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_pos")
    );
    assert_eq!(bad_obj.get("line"), Some(&JsonValue::Int(3)));
    assert_eq!(bad_obj.get("record"), Some(&JsonValue::Int(0)));

    // Invalid config -> exit code 3
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-stats",
            "--config",
            r#"{"passOnly":true}"#,
            "--input",
            sample_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
}

#[test]
fn vcf_filter_recipe_copy_and_structured_errors() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let sample_vcf = root.join("crates/vcf-filter/fixtures/sample.vcf");
    let expected_q30 =
        std::fs::read(root.join("crates/vcf-filter/fixtures/expected-biallelic-q30.vcf")).unwrap();
    let invalid_qual_vcf = root.join("crates/vcf-filter/fixtures/invalid-qual.vcf");

    // 1. Standalone moonwater run moonwater.vcf-filter
    let ok = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-filter",
            "--config",
            r#"{"biallelicOnly":true,"chrom":"","minQual":30,"missingQualPolicy":"drop","passOnly":true,"variantType":"all"}"#,
            "--input",
            sample_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(ok.stdout, expected_q30);

    // 2. Invalid QUAL -> exit code 2 with kind="invalid_qual" + line/record
    let bad = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-filter",
            "--config",
            r#"{"biallelicOnly":false,"chrom":"","minQual":0,"missingQualPolicy":"keep","passOnly":false,"variantType":"all"}"#,
            "--input",
            invalid_qual_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    let bad_err = parse_json(std::str::from_utf8(&bad.stderr).unwrap()).unwrap();
    let bad_obj = bad_err.as_object().unwrap();
    assert_eq!(
        bad_obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_qual")
    );
    assert_eq!(bad_obj.get("line"), Some(&JsonValue::Int(3)));
    assert_eq!(bad_obj.get("record"), Some(&JsonValue::Int(0)));

    // 3. --max-records limit -> exit code 4 with too_many_records
    let limited = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-filter",
            "--config",
            r#"{"biallelicOnly":false,"chrom":"","minQual":0,"missingQualPolicy":"keep","passOnly":false,"variantType":"all"}"#,
            "--max-records",
            "3",
            "--input",
            sample_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(limited.status.code(), Some(4));
    let lim_err = parse_json(std::str::from_utf8(&limited.stderr).unwrap()).unwrap();
    assert_eq!(
        lim_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("too_many_records")
    );

    // 4. check-recipe + run-recipe on recipes/vcf-filter-and-stats.json
    let recipe_path = root.join("recipes/vcf-filter-and-stats.json");
    let check_out = moonwater_bin()
        .args(["check-recipe", recipe_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        check_out.status.success(),
        "{}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let check_json = parse_json(std::str::from_utf8(&check_out.stdout).unwrap()).unwrap();
    assert_eq!(
        check_json
            .as_object()
            .unwrap()
            .get("composition")
            .and_then(JsonValue::as_str),
        Some("compatible")
    );

    let run_out = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input",
            sample_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&run_out.stdout).unwrap().trim(),
        r#"{"chromCount":3,"chromosomes":[{"chrom":"chr1","indelCount":1,"mnpCount":0,"multiallelicCount":0,"otherCount":0,"passCount":3,"recordCount":3,"snpCount":2,"tsCount":2,"tvCount":0},{"chrom":"chr10","indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":1,"passCount":1,"recordCount":1,"snpCount":0,"tsCount":0,"tvCount":0},{"chrom":"chr2","indelCount":0,"mnpCount":1,"multiallelicCount":0,"otherCount":0,"passCount":1,"recordCount":1,"snpCount":0,"tsCount":0,"tvCount":0}],"indelCount":1,"mnpCount":1,"multiallelicCount":0,"otherCount":1,"passCount":5,"recordCount":5,"sampleCount":2,"snpCount":2,"tsCount":2,"tvCount":0}"#
    );

    // 5. copy moonwater.vcf-filter --with-vcfio --with-tests
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dest = std::env::temp_dir().join(format!("moonwater-copy-vcf-{stamp}"));
    let copy_out = moonwater_bin()
        .args([
            "copy",
            "moonwater.vcf-filter",
            "--to",
            dest.to_str().unwrap(),
            "--with-vcfio",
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
    assert!(dest.join("vcf_filter.rs").exists());
    assert!(dest.join("vcfio/src/lib.rs").exists());
    assert!(dest.join("tests/vcf_filter_conformance.rs").exists());
    assert!(!dest.join("seqio").exists());
    let _ = std::fs::remove_dir_all(&dest);
}

#[test]
fn cli_threads_flag_matches_single_thread_and_rejects_zero() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    // Build a multi-batch (>600 KiB) synthetic FASTQ & FASTA so worker pools actually execute multiple batches.
    let mut fasta = Vec::with_capacity(700_000);
    let mut fastq = Vec::with_capacity(1_400_000);
    let seq = b"ACGTACGTACGTTGCATGCAACGTACGTACGTACGTTGCATGCAACGTACGTACGTACGTTGCATGCAACGTACGTACGTACGTTGCATGCAACGTACGT";
    let qual = b"!\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~!\"#$%&";
    for i in 0..6_000usize {
        fasta.extend_from_slice(format!(">c_{i}\n").as_bytes());
        fasta.extend_from_slice(seq);
        fasta.push(b'\n');

        fastq.extend_from_slice(format!("@r_{i}\n").as_bytes());
        fastq.extend_from_slice(seq);
        fastq.extend_from_slice(b"\n+\n");
        fastq.extend_from_slice(qual);
        fastq.push(b'\n');
    }

    // 1. moonwater run moonwater.seq-kmer --threads 4 == --threads 1
    let kmer_cfg = r#"{"format":"fasta","alphabet":"dna","k":9,"canonical":true,"ambiguousBasePolicy":"skip","minCount":1}"#;
    let run_kmer = |threads: &str| {
        let mut child = moonwater_bin()
            .args([
                "run",
                "moonwater.seq-kmer",
                "--config",
                kmer_cfg,
                "--threads",
                threads,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(&fasta).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "seq-kmer --threads {threads} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let kmer_t1 = run_kmer("1");
    let kmer_t4 = run_kmer("4");
    assert_eq!(kmer_t4, kmer_t1);

    // 2. moonwater run moonwater.seq-revcomp --threads 4 == --threads 1
    let rc_cfg =
        r#"{"format":"fastq","alphabet":"dna","unknownBytePolicy":"reject","lineWidth":0}"#;
    let run_rc = |threads: &str| {
        let mut child = moonwater_bin()
            .args([
                "run",
                "moonwater.seq-revcomp",
                "--config",
                rc_cfg,
                "--threads",
                threads,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let fq_clone = fastq.clone();
        let mut stdin = child.stdin.take().unwrap();
        let writer_thread = std::thread::spawn(move || {
            stdin.write_all(&fq_clone).unwrap();
        });
        let out = child.wait_with_output().unwrap();
        writer_thread.join().unwrap();
        assert!(
            out.status.success(),
            "seq-revcomp --threads {threads} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let rc_t1 = run_rc("1");
    let rc_t4 = run_rc("4");
    assert_eq!(rc_t4, rc_t1);

    // 3. moonwater run-recipe --threads 4 == --threads 1 for filter-revcomp-stats & filter-and-kmer
    for recipe_file in [
        "recipes/filter-revcomp-stats.json",
        "recipes/filter-and-kmer.json",
    ] {
        let recipe_path = root.join(recipe_file);
        let run_rec = |threads: &str| {
            let mut child = moonwater_bin()
                .args([
                    "run-recipe",
                    recipe_path.to_str().unwrap(),
                    "--threads",
                    threads,
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let fa_clone = fasta.clone();
            let mut stdin = child.stdin.take().unwrap();
            let writer_thread = std::thread::spawn(move || {
                stdin.write_all(&fa_clone).unwrap();
            });
            let out = child.wait_with_output().unwrap();
            writer_thread.join().unwrap();
            assert!(
                out.status.success(),
                "run-recipe {recipe_file} --threads {threads} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        assert_eq!(run_rec("4"), run_rec("1"));
    }

    // 4. --threads 0 rejected with exit code 3 (`invalid_config`) on both run and run-recipe
    let bad_run = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-kmer",
            "--config",
            kmer_cfg,
            "--threads",
            "0",
        ])
        .output()
        .unwrap();
    assert_eq!(bad_run.status.code(), Some(3));
    let bad_run_json = parse_json(std::str::from_utf8(&bad_run.stderr).unwrap()).unwrap();
    assert_eq!(
        bad_run_json
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("invalid_config")
    );

    let bad_recipe = moonwater_bin()
        .args([
            "run-recipe",
            root.join("recipes/filter-and-kmer.json").to_str().unwrap(),
            "--threads",
            "0",
        ])
        .output()
        .unwrap();
    assert_eq!(bad_recipe.status.code(), Some(3));
    let bad_rec_json = parse_json(std::str::from_utf8(&bad_recipe.stderr).unwrap()).unwrap();
    assert_eq!(
        bad_rec_json
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("invalid_config")
    );
}

#[test]
fn cli_threads_auto_default_matches_explicit_threads_and_rejects_invalid() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "moonwater-threads-auto-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    // 1. Small file (< 128 KiB): omitted, auto, 1, 4 must be byte-for-byte identical (including receipts).
    let small_fq = dir.join("small.fq");
    let seq = b"ACGTACGTACGTTGCATGCAACGTACGTACGTACGTTGCATGCAACGTACGT";
    let qual = b"IIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII";
    let mut small_bytes = Vec::new();
    for i in 0..50usize {
        small_bytes.extend_from_slice(format!("@r_{i}\n").as_bytes());
        small_bytes.extend_from_slice(seq);
        small_bytes.extend_from_slice(b"\n+\n");
        small_bytes.extend_from_slice(qual);
        small_bytes.push(b'\n');
    }
    assert!(small_bytes.len() < 128 * 1024);
    std::fs::write(&small_fq, &small_bytes).unwrap();

    // 2. Large file (> 128 KiB): omitted, auto, 1, 4 must be byte-for-byte identical (including receipts).
    let large_fq = dir.join("large.fq");
    let mut large_bytes = Vec::with_capacity(220_000);
    for i in 0..2_000usize {
        large_bytes.extend_from_slice(format!("@lr_{i}\n").as_bytes());
        large_bytes.extend_from_slice(seq);
        large_bytes.extend_from_slice(b"\n+\n");
        large_bytes.extend_from_slice(qual);
        large_bytes.push(b'\n');
    }
    assert!(large_bytes.len() > 128 * 1024);
    std::fs::write(&large_fq, &large_bytes).unwrap();

    for (label, fq_path) in [("small", &small_fq), ("large", &large_fq)] {
        let mut ref_out: Option<Vec<u8>> = None;
        let mut ref_rcpt: Option<Vec<u8>> = None;
        for mode in [None, Some("auto"), Some("1"), Some("4")] {
            let rcpt = dir.join(format!(
                "seq_stats_{label}_{}.rcpt.json",
                mode.unwrap_or("default")
            ));
            let mut cmd = moonwater_bin();
            cmd.args([
                "run",
                "moonwater.seq-stats",
                "--config",
                r#"{"format":"fastq"}"#,
                "--input",
                fq_path.to_str().unwrap(),
                "--receipt",
                rcpt.to_str().unwrap(),
            ]);
            if let Some(m) = mode {
                cmd.args(["--threads", m]);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "seq-stats {label} mode={mode:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let rcpt_bytes = std::fs::read(&rcpt).unwrap();
            if let Some(r) = &ref_out {
                assert_eq!(&out.stdout, r, "stdout mismatch for {label} mode={mode:?}");
                assert_eq!(
                    &rcpt_bytes,
                    ref_rcpt.as_ref().unwrap(),
                    "receipt mismatch for {label} mode={mode:?}"
                );
            } else {
                ref_out = Some(out.stdout);
                ref_rcpt = Some(rcpt_bytes);
            }
        }
    }

    // 3. Large VCF -> BCF -> VCF and BAM filter / redact parity across omitted, auto, 1, 4.
    let vcf_path = dir.join("large.vcf");
    let mut vcf = String::from(
        "##fileformat=VCFv4.2\n\
         ##contig=<ID=chr1,length=1000000>\n\
         ##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n\
         ##FILTER=<ID=PASS,Description=\"Pass\">\n\
         ##FORMAT=<ID=GT,Number=1,Type=String,Description=\"GT\">\n\
         #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
    );
    for i in 0..4_500usize {
        vcf.push_str(&format!(
            "chr1\t{}\t.\tA\tG\t40\tPASS\tDP={}\tGT\t0/1\n",
            i + 1,
            10 + (i % 50)
        ));
    }
    assert!(vcf.len() > 128 * 1024);
    std::fs::write(&vcf_path, vcf.as_bytes()).unwrap();

    let run_tool = |tool: &str, cfg: &str, input: &std::path::Path, mode: Option<&str>| {
        let mut cmd = moonwater_bin();
        cmd.args([
            "run",
            tool,
            "--config",
            cfg,
            "--input",
            input.to_str().unwrap(),
        ]);
        if let Some(m) = mode {
            cmd.args(["--threads", m]);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{tool} mode={mode:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    let bcf_default = run_tool("moonwater.vcf-to-bcf", "{}", &vcf_path, None);
    assert_eq!(
        bcf_default,
        run_tool("moonwater.vcf-to-bcf", "{}", &vcf_path, Some("auto"))
    );
    assert_eq!(
        bcf_default,
        run_tool("moonwater.vcf-to-bcf", "{}", &vcf_path, Some("1"))
    );
    assert_eq!(
        bcf_default,
        run_tool("moonwater.vcf-to-bcf", "{}", &vcf_path, Some("4"))
    );

    let bcf_path = dir.join("large.bcf");
    std::fs::write(&bcf_path, &bcf_default).unwrap();
    let vcf_rt_default = run_tool("moonwater.bcf-to-vcf", "{}", &bcf_path, None);
    assert_eq!(
        vcf_rt_default,
        run_tool("moonwater.bcf-to-vcf", "{}", &bcf_path, Some("auto"))
    );
    assert_eq!(
        vcf_rt_default,
        run_tool("moonwater.bcf-to-vcf", "{}", &bcf_path, Some("1"))
    );
    assert_eq!(
        vcf_rt_default,
        run_tool("moonwater.bcf-to-vcf", "{}", &bcf_path, Some("4"))
    );

    let sample_bam = root.join("crates/bam-stats/fixtures/sample.bam");
    let filt_default = run_tool("moonwater.bam-filter", "{}", &sample_bam, None);
    assert_eq!(
        filt_default,
        run_tool("moonwater.bam-filter", "{}", &sample_bam, Some("auto"))
    );
    assert_eq!(
        filt_default,
        run_tool("moonwater.bam-filter", "{}", &sample_bam, Some("1"))
    );
    assert_eq!(
        filt_default,
        run_tool("moonwater.bam-filter", "{}", &sample_bam, Some("4"))
    );

    let red_default = run_tool("moonwater.bam-redact", r#"{"seed":42}"#, &sample_bam, None);
    assert_eq!(
        red_default,
        run_tool(
            "moonwater.bam-redact",
            r#"{"seed":42}"#,
            &sample_bam,
            Some("auto")
        )
    );
    assert_eq!(
        red_default,
        run_tool(
            "moonwater.bam-redact",
            r#"{"seed":42}"#,
            &sample_bam,
            Some("1")
        )
    );
    assert_eq!(
        red_default,
        run_tool(
            "moonwater.bam-redact",
            r#"{"seed":42}"#,
            &sample_bam,
            Some("4")
        )
    );

    // 4. run-recipe --threads auto matches --threads 1
    let large_fa = dir.join("large.fa");
    let mut large_fa_bytes = Vec::with_capacity(220_000);
    for i in 0..3_000usize {
        large_fa_bytes.extend_from_slice(format!(">lf_{i}\n").as_bytes());
        large_fa_bytes.extend_from_slice(seq);
        large_fa_bytes.push(b'\n');
    }
    assert!(large_fa_bytes.len() > 128 * 1024);
    std::fs::write(&large_fa, &large_fa_bytes).unwrap();

    let recipe_path = root.join("recipes/filter-and-kmer.json");
    let run_rec = |mode: Option<&str>| {
        let mut cmd = moonwater_bin();
        cmd.args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input",
            large_fa.to_str().unwrap(),
        ]);
        if let Some(m) = mode {
            cmd.args(["--threads", m]);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "run-recipe mode={mode:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let rec_default = run_rec(None);
    assert_eq!(rec_default, run_rec(Some("auto")));
    assert_eq!(rec_default, run_rec(Some("1")));

    // 5. Invalid --threads values exit 3 (invalid_config)
    for bad in ["0", "bogus", "AUTO"] {
        let res = moonwater_bin()
            .args([
                "run",
                "moonwater.seq-stats",
                "--config",
                r#"{"format":"fastq"}"#,
                "--threads",
                bad,
            ])
            .output()
            .unwrap();
        assert_eq!(res.status.code(), Some(3), "--threads {bad} should exit 3");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bed_intersect_multi_input_cli_and_error_cases() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let fx = root.join("crates/bed-intersect/fixtures");
    let a_path = fx.join("a.bed");
    let b_path = fx.join("b.bed");
    let invalid_path = fx.join("invalid-inverted.bed");

    // 1. All 3 modes via repeatable `--input-port a=... --input-port b=...`
    for (mode, expected_file) in [
        ("intersect", "expected-intersect.bed"),
        ("keep-a", "expected-keep-a.bed"),
        ("exclude-a", "expected-exclude-a.bed"),
    ] {
        let expected = std::fs::read(fx.join(expected_file)).unwrap();
        let out = moonwater_bin()
            .args([
                "run",
                "moonwater.bed-intersect",
                "--config",
                &format!(r#"{{"mode":"{mode}"}}"#),
                "--input-port",
                &format!("a={}", a_path.display()),
                "--input-port",
                &format!("b={}", b_path.display()),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mode={mode} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected, "mismatch for mode={mode}");
    }

    // 2. Reading one port (`a=-`) from stdin works seamlessly
    let expected_int = std::fs::read(fx.join("expected-intersect.bed")).unwrap();
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            "a=-",
            "--input-port",
            &format!("b={}", b_path.display()),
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
        .write_all(&std::fs::read(&a_path).unwrap())
        .unwrap();
    let stdin_out = child.wait_with_output().unwrap();
    assert!(
        stdin_out.status.success(),
        "{}",
        String::from_utf8_lossy(&stdin_out.stderr)
    );
    assert_eq!(stdin_out.stdout, expected_int);

    // 3. Config/usage errors return exit code 3:
    //    --input on multi-input, missing port, unknown port, duplicate port, both stdin, --decompress gzip
    let a_arg = format!("a={}", a_path.display());
    let b_arg = format!("b={}", b_path.display());
    let bad_arg_sets: Vec<Vec<&str>> = vec![
        vec![
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input",
            a_path.to_str().unwrap(),
        ],
        vec![
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &a_arg,
        ],
        vec![
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &a_arg,
            "--input-port",
            &b_arg,
            "--input-port",
            "c=/tmp/nope",
        ],
        vec![
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &a_arg,
            "--input-port",
            &a_arg,
        ],
        vec![
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            "a=-",
            "--input-port",
            "b=-",
        ],
        vec![
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--decompress",
            "gzip",
            "--input-port",
            &a_arg,
            "--input-port",
            &b_arg,
        ],
    ];
    for args in bad_arg_sets {
        let out = moonwater_bin().args(&args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(3),
            "expected exit 3 for {:?}, got {:?}: {}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 4. Inverted interval on port a -> exit code 2 with empty_or_inverted_interval
    let inv = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &format!("a={}", invalid_path.display()),
            "--input-port",
            &b_arg,
        ])
        .output()
        .unwrap();
    assert_eq!(inv.status.code(), Some(2));
    let inv_err = parse_json(std::str::from_utf8(&inv.stderr).unwrap()).unwrap();
    assert_eq!(
        inv_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("empty_or_inverted_interval")
    );

    // 5. --max-records limit -> exit code 4 with too_many_records
    let limited = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--max-records",
            "2",
            "--input-port",
            &a_arg,
            "--input-port",
            &b_arg,
        ])
        .output()
        .unwrap();
    assert_eq!(limited.status.code(), Some(4));
    let lim_err = parse_json(std::str::from_utf8(&limited.stderr).unwrap()).unwrap();
    assert_eq!(
        lim_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("too_many_records")
    );
}

#[test]
fn cli_threads_flag_wave2_variants_and_qc_tools_and_recipes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    // Multi-batch (>600 KiB) synthetic FASTA, FASTQ, and VCF inputs.
    let mut fasta = Vec::with_capacity(700_000);
    let mut fastq = Vec::with_capacity(1_400_000);
    let seq = b"ACGTACGTACGTTGCATGCAACGTACGTACGTACGTTGCATGCAACGTACGTACGTACGTTGCATGCAACGTACGTACGTACGTTGCATGCAACGTACGT";
    let qual = b"!\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~!\"#$%&";
    for i in 0..6_000usize {
        fasta.extend_from_slice(format!(">c_{i}\n").as_bytes());
        fasta.extend_from_slice(seq);
        fasta.push(b'\n');

        fastq.extend_from_slice(format!("@r_{i}\n").as_bytes());
        fastq.extend_from_slice(seq);
        fastq.extend_from_slice(b"\n+\n");
        fastq.extend_from_slice(qual);
        fastq.push(b'\n');
    }

    let mut vcf = Vec::with_capacity(800_000);
    vcf.extend_from_slice(
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n",
    );
    let alts = ["G", "T", "G,A", "AT", "."];
    let quals = ["50.5", "29.9999999999999999", "3e1", ".", "12"];
    let filters = ["PASS", "PASS", "LowQual", "PASS"];
    for i in 0..12_000usize {
        let chrom = match i % 3 {
            0 => "chr1",
            1 => "chr2",
            _ => "chr10",
        };
        vcf.extend_from_slice(
            format!(
                "{chrom}\t{}\t.\tA\t{}\t{}\t{}\tDP={}\tGT\t0/1\t1/1\n",
                i + 1,
                alts[i % alts.len()],
                quals[i % quals.len()],
                filters[i % filters.len()],
                20 + (i % 80),
            )
            .as_bytes(),
        );
    }

    let run_piped = |args: &[&str], payload: &[u8]| -> Vec<u8> {
        let mut child = moonwater_bin()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let data = payload.to_vec();
        let mut stdin = child.stdin.take().unwrap();
        let writer_thread = std::thread::spawn(move || {
            stdin.write_all(&data).unwrap();
        });
        let out = child.wait_with_output().unwrap();
        writer_thread.join().unwrap();
        assert!(
            out.status.success(),
            "command {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    // 1. moonwater.vcf-stats --threads 4 == --threads 1
    assert_eq!(
        run_piped(
            &[
                "run",
                "moonwater.vcf-stats",
                "--config",
                "{}",
                "--threads",
                "4"
            ],
            &vcf
        ),
        run_piped(
            &[
                "run",
                "moonwater.vcf-stats",
                "--config",
                "{}",
                "--threads",
                "1"
            ],
            &vcf
        )
    );

    // 2. moonwater.vcf-filter --threads 4 == --threads 1
    let vcf_flt_cfg = r#"{"biallelicOnly":true,"chrom":"","minQual":30,"missingQualPolicy":"drop","passOnly":true,"variantType":"all"}"#;
    assert_eq!(
        run_piped(
            &[
                "run",
                "moonwater.vcf-filter",
                "--config",
                vcf_flt_cfg,
                "--threads",
                "4"
            ],
            &vcf
        ),
        run_piped(
            &[
                "run",
                "moonwater.vcf-filter",
                "--config",
                vcf_flt_cfg,
                "--threads",
                "1"
            ],
            &vcf
        )
    );

    // 3. moonwater.seq-stats --threads 4 == --threads 1
    let seq_stats_cfg = r#"{"format":"fasta"}"#;
    assert_eq!(
        run_piped(
            &[
                "run",
                "moonwater.seq-stats",
                "--config",
                seq_stats_cfg,
                "--threads",
                "4"
            ],
            &fasta
        ),
        run_piped(
            &[
                "run",
                "moonwater.seq-stats",
                "--config",
                seq_stats_cfg,
                "--threads",
                "1"
            ],
            &fasta
        )
    );

    // 4. moonwater.seq-qual --threads 4 == --threads 1
    let seq_qual_cfg = r#"{"encoding":"phred33"}"#;
    assert_eq!(
        run_piped(
            &[
                "run",
                "moonwater.seq-qual",
                "--config",
                seq_qual_cfg,
                "--threads",
                "4"
            ],
            &fastq
        ),
        run_piped(
            &[
                "run",
                "moonwater.seq-qual",
                "--config",
                seq_qual_cfg,
                "--threads",
                "1"
            ],
            &fastq
        )
    );

    // 5. moonwater.seq-filter --threads 4 == --threads 1
    let seq_flt_cfg =
        r#"{"format":"fastq","minLength":50,"maxLength":200,"maxNBases":2,"lineWidth":0}"#;
    assert_eq!(
        run_piped(
            &[
                "run",
                "moonwater.seq-filter",
                "--config",
                seq_flt_cfg,
                "--threads",
                "4"
            ],
            &fastq
        ),
        run_piped(
            &[
                "run",
                "moonwater.seq-filter",
                "--config",
                seq_flt_cfg,
                "--threads",
                "1"
            ],
            &fastq
        )
    );

    // 6. Curated recipes: vcf-filter-and-stats.json and filter-and-stats.json (--threads 4 == --threads 1)
    let vcf_recipe = root.join("recipes/vcf-filter-and-stats.json");
    assert_eq!(
        run_piped(
            &["run-recipe", vcf_recipe.to_str().unwrap(), "--threads", "4"],
            &vcf
        ),
        run_piped(
            &["run-recipe", vcf_recipe.to_str().unwrap(), "--threads", "1"],
            &vcf
        )
    );

    let seq_recipe = root.join("recipes/filter-and-stats.json");
    assert_eq!(
        run_piped(
            &["run-recipe", seq_recipe.to_str().unwrap(), "--threads", "4"],
            &fasta
        ),
        run_piped(
            &["run-recipe", seq_recipe.to_str().unwrap(), "--threads", "1"],
            &fasta
        )
    );
}

#[test]
fn vcf_bed_intersect_multi_input_cli_and_mismatch_guardrail() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let fx = root.join("crates/vcf-bed-intersect/fixtures");
    let panel_path = fx.join("panel.bed");
    let variants_path = fx.join("variants.vcf");
    let mismatch_path = fx.join("mismatch-no-chr.bed");
    let invalid_pos_path = fx.join("invalid-pos.vcf");

    // 1. keep & exclude modes match goldens via `--input-port variants=... --input-port regions=...`
    for (mode, expected_file) in [
        ("keep", "expected-keep.vcf"),
        ("exclude", "expected-exclude.vcf"),
    ] {
        let expected = std::fs::read(fx.join(expected_file)).unwrap();
        let out = moonwater_bin()
            .args([
                "run",
                "moonwater.vcf-bed-intersect",
                "--config",
                &format!(r#"{{"chromMismatchPolicy":"reject","mode":"{mode}"}}"#),
                "--input-port",
                &format!("variants={}", variants_path.display()),
                "--input-port",
                &format!("regions={}", panel_path.display()),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mode={mode} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected, "mismatch for mode={mode}");
    }

    // 2. Silent chromosome mismatch rejected with exit code 2, kind `chrom_naming_mismatch`, and 0 stdout bytes
    for mode in ["keep", "exclude"] {
        let bad = moonwater_bin()
            .args([
                "run",
                "moonwater.vcf-bed-intersect",
                "--config",
                &format!(r#"{{"chromMismatchPolicy":"reject","mode":"{mode}"}}"#),
                "--input-port",
                &format!("variants={}", variants_path.display()),
                "--input-port",
                &format!("regions={}", mismatch_path.display()),
            ])
            .output()
            .unwrap();
        assert_eq!(bad.status.code(), Some(2));
        assert!(
            bad.stdout.is_empty(),
            "expected 0 stdout bytes on mismatch in mode={mode}"
        );
        let err = parse_json(std::str::from_utf8(&bad.stderr).unwrap()).unwrap();
        assert_eq!(
            err.as_object()
                .unwrap()
                .get("kind")
                .and_then(JsonValue::as_str),
            Some("chrom_naming_mismatch")
        );
    }

    // 3. Explicit chromMismatchPolicy=ignore emits header-only in keep and full VCF in exclude
    let expected_hdr = std::fs::read(fx.join("expected-empty-keep.vcf")).unwrap();
    let ign_keep = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-bed-intersect",
            "--config",
            r#"{"chromMismatchPolicy":"ignore","mode":"keep"}"#,
            "--input-port",
            &format!("variants={}", variants_path.display()),
            "--input-port",
            &format!("regions={}", mismatch_path.display()),
        ])
        .output()
        .unwrap();
    assert!(ign_keep.status.success());
    assert_eq!(ign_keep.stdout, expected_hdr);

    let full_vcf = std::fs::read(&variants_path).unwrap();
    let ign_excl = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-bed-intersect",
            "--config",
            r#"{"chromMismatchPolicy":"ignore","mode":"exclude"}"#,
            "--input-port",
            &format!("variants={}", variants_path.display()),
            "--input-port",
            &format!("regions={}", mismatch_path.display()),
        ])
        .output()
        .unwrap();
    assert!(ign_excl.status.success());
    assert_eq!(ign_excl.stdout, full_vcf);

    // 4. Malformed VCF POS=0 -> exit code 2 with invalid_pos
    let inv = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-bed-intersect",
            "--config",
            r#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
            "--input-port",
            &format!("variants={}", invalid_pos_path.display()),
            "--input-port",
            &format!("regions={}", panel_path.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(inv.status.code(), Some(2));
    let inv_err = parse_json(std::str::from_utf8(&inv.stderr).unwrap()).unwrap();
    assert_eq!(
        inv_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("invalid_pos")
    );
}

#[test]
fn fastq_pair_check_multi_input_cli_report_and_reject() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let fx = root.join("crates/fastq-pair-check/fixtures");
    let sync_r1 = fx.join("sync-r1.fq");
    let sync_r2 = fx.join("sync-r2.fq");
    let mismatch_r1 = fx.join("mismatch-r1.fq");
    let mismatch_r2 = fx.join("mismatch-r2.fq");
    let truncated_r2 = fx.join("truncated-r2.fq");
    let invalid_r1 = fx.join("invalid-r1.fq");

    let expected_sync = std::fs::read_to_string(fx.join("expected-sync.json")).unwrap();
    let expected_mismatch =
        std::fs::read_to_string(fx.join("expected-mismatch-report.json")).unwrap();
    let expected_truncated =
        std::fs::read_to_string(fx.join("expected-truncated-report.json")).unwrap();

    // 1. Synchronized R1/R2 matches golden under default/explicit report config
    let ok = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
            "--input-port",
            &format!("r1={}", sync_r1.display()),
            "--input-port",
            &format!("r2={}", sync_r2.display()),
        ])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&ok.stdout).unwrap().trim(),
        expected_sync.trim()
    );

    // 2. Desynchronized R1/R2 under report policy matches golden
    let mis_rep = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
            "--input-port",
            &format!("r1={}", mismatch_r1.display()),
            "--input-port",
            &format!("r2={}", mismatch_r2.display()),
        ])
        .output()
        .unwrap();
    assert!(
        mis_rep.status.success(),
        "{}",
        String::from_utf8_lossy(&mis_rep.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&mis_rep.stdout).unwrap().trim(),
        expected_mismatch.trim()
    );

    // 3. Truncated R2 under report policy matches golden
    let trunc_rep = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
            "--input-port",
            &format!("r1={}", sync_r1.display()),
            "--input-port",
            &format!("r2={}", truncated_r2.display()),
        ])
        .output()
        .unwrap();
    assert!(
        trunc_rep.status.success(),
        "{}",
        String::from_utf8_lossy(&trunc_rep.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&trunc_rep.stdout).unwrap().trim(),
        expected_truncated.trim()
    );

    // 4. Desynchronized R1/R2 under reject policy fails with exit code 2 and kind `pair_mismatch`
    let rej = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"reject"}"#,
            "--input-port",
            &format!("r1={}", mismatch_r1.display()),
            "--input-port",
            &format!("r2={}", mismatch_r2.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(rej.status.code(), Some(2));
    assert!(rej.stdout.is_empty());
    let rej_err = parse_json(std::str::from_utf8(&rej.stderr).unwrap()).unwrap();
    let rej_obj = rej_err.as_object().unwrap();
    assert_eq!(
        rej_obj.get("kind").and_then(JsonValue::as_str),
        Some("pair_mismatch")
    );
    assert_eq!(rej_obj.get("record"), Some(&JsonValue::Int(1)));

    // 5. Malformed FASTQ on r1 -> exit code 2 with `length_mismatch`
    let inv = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
            "--input-port",
            &format!("r1={}", invalid_r1.display()),
            "--input-port",
            &format!("r2={}", sync_r2.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(inv.status.code(), Some(2));
    let inv_err = parse_json(std::str::from_utf8(&inv.stderr).unwrap()).unwrap();
    assert_eq!(
        inv_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("length_mismatch")
    );
}

#[test]
fn bam_allele_counts_shortcut_threads_parity_and_validation() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let fx = root.join("crates/bam-allele-counts/fixtures");
    let bam_path = fx.join("sample.bam");
    let sites_path = fx.join("sites.vcf");
    let expected = std::fs::read(fx.join("expected-default.json")).unwrap();

    // 1. Help text advertises --threads <N|auto>
    let help = moonwater_bin()
        .args(["bam-allele-counts", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    assert!(
        help_text.contains("--threads <N|auto>"),
        "expected --threads in bam-allele-counts --help:\n{help_text}"
    );

    // 2. Default (omitted), --threads auto, --threads 1, and --threads 4 produce identical output
    let run_with_threads = |mode: Option<&str>| {
        let mut cmd = moonwater_bin();
        cmd.args([
            "bam-allele-counts",
            "--alignments",
            bam_path.to_str().unwrap(),
            "--sites",
            sites_path.to_str().unwrap(),
        ]);
        if let Some(m) = mode {
            cmd.args(["--threads", m]);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "bam-allele-counts mode={mode:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    let out_default = run_with_threads(None);
    let out_auto = run_with_threads(Some("auto"));
    let out_t1 = run_with_threads(Some("1"));
    let out_t4 = run_with_threads(Some("4"));
    assert_eq!(out_default, expected);
    assert_eq!(out_auto, out_t1);
    assert_eq!(out_t4, out_t1);
    assert_eq!(out_default, out_t1);

    // 3. Reject --threads 0 and invalid --threads values with exit code 3 (`invalid_config`)
    for bad in ["0", "bogus", "AUTO"] {
        let res = moonwater_bin()
            .args([
                "bam-allele-counts",
                "--alignments",
                bam_path.to_str().unwrap(),
                "--sites",
                sites_path.to_str().unwrap(),
                "--threads",
                bad,
            ])
            .output()
            .unwrap();
        assert_eq!(
            res.status.code(),
            Some(3),
            "bam-allele-counts --threads {bad} should exit 3, stderr: {}",
            String::from_utf8_lossy(&res.stderr)
        );
        let err = parse_json(std::str::from_utf8(&res.stderr).unwrap()).unwrap();
        assert_eq!(
            err.as_object()
                .unwrap()
                .get("kind")
                .and_then(JsonValue::as_str),
            Some("invalid_config")
        );
    }
}
