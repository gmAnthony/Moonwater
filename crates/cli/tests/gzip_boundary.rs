//! Native end-to-end integration tests for the explicit opt-in `--decompress gzip`
//! boundary in `moonwater run` and `moonwater run-recipe`.

#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn gzip_fixture(name: &str) -> PathBuf {
    repo_root()
        .join("crates/gzip-decompress/fixtures")
        .join(name)
}

fn recipe_path(name: &str) -> PathBuf {
    repo_root().join("recipes").join(name)
}

fn parse_error_json(stderr: &[u8]) -> std::collections::BTreeMap<String, JsonValue> {
    let text = std::str::from_utf8(stderr).expect("stderr utf-8");
    let parsed = parse_json(text.trim()).expect("stderr valid JSON");
    parsed.as_object().expect("stderr JSON object").clone()
}

#[test]
fn run_seq_stats_with_opt_in_gzip_decompress_matches_exact_json() {
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--decompress",
            "gzip",
            "--input",
        ])
        .arg(gzip_fixture("sample.fa.gz"))
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&out.stdout).unwrap().trim(),
        r#"{"baseCounts":{"a":4,"c":4,"g":4,"n":0,"other":0,"t":4,"u":0},"calledBases":16,"emptyRecordCount":0,"gcBases":8,"l50":1,"maxLength":8,"minLength":8,"n50":8,"recordCount":2,"totalBases":16}"#
    );
}

#[test]
fn run_bed_merge_with_opt_in_bgzf_decompress_produces_exact_bed3() {
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-merge",
            "--config",
            r#"{"distance":0}"#,
            "--decompress",
            "gzip",
            "--input",
        ])
        .arg(gzip_fixture("bgzf-multi.bed.gz"))
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&out.stdout).unwrap(),
        "chr1\t10\t40\nchr2\t100\t150\n"
    );
}

#[test]
fn run_recipe_bed_merge_and_stats_with_opt_in_bgzf_decompress() {
    let out = moonwater_bin()
        .arg("run-recipe")
        .arg(recipe_path("bed-merge-and-stats.json"))
        .args(["--decompress", "gzip", "--input"])
        .arg(gzip_fixture("bgzf-multi.bed.gz"))
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let plain_out = moonwater_bin()
        .arg("run-recipe")
        .arg(recipe_path("bed-merge-and-stats.json"))
        .arg("--input")
        .arg(gzip_fixture("expected-bgzf-multi.bed"))
        .output()
        .unwrap();
    assert!(plain_out.status.success());
    assert_eq!(out.stdout, plain_out.stdout);
    assert_eq!(
        std::str::from_utf8(&out.stdout).unwrap().trim(),
        r#"{"chromCount":2,"chromosomes":[{"chrom":"chr1","intervalCount":1,"mergedBases":30,"mergedIntervalCount":1,"totalBases":30},{"chrom":"chr2","intervalCount":1,"mergedBases":50,"mergedIntervalCount":1,"totalBases":50}],"intervalCount":2,"maxLength":50,"medianLength":30,"mergedBases":80,"mergedIntervalCount":2,"minLength":30,"totalBases":80}"#
    );
}

#[test]
fn run_seq_stats_without_opt_in_still_rejects_gzip_as_compressed_input() {
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--input",
        ])
        .arg(gzip_fixture("sample.fa.gz"))
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = parse_error_json(&out.stderr);
    assert_eq!(err.get("exitCode"), Some(&JsonValue::Int(2)));
    assert_eq!(
        err.get("kind"),
        Some(&JsonValue::String("compressed_input".to_string()))
    );
}

#[test]
fn opt_in_decompress_rejects_plain_text_empty_corrupt_invalid_codec_and_self_combination() {
    // Plain text input with --decompress gzip -> exit 2 (invalid_gzip), no stdout
    let plain_out = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--decompress",
            "gzip",
            "--input",
        ])
        .arg(gzip_fixture("invalid-plain.txt"))
        .output()
        .unwrap();
    assert_eq!(plain_out.status.code(), Some(2));
    assert!(plain_out.stdout.is_empty());
    let plain_err = parse_error_json(&plain_out.stderr);
    assert_eq!(plain_err.get("exitCode"), Some(&JsonValue::Int(2)));
    assert_eq!(
        plain_err.get("kind"),
        Some(&JsonValue::String("invalid_gzip".to_string()))
    );

    // Empty stdin with --decompress gzip -> exit 2 (empty_input), no stdout
    let empty_child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--decompress",
            "gzip",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let empty_out = empty_child.wait_with_output().unwrap();
    assert_eq!(empty_out.status.code(), Some(2));
    assert!(empty_out.stdout.is_empty());
    let empty_err = parse_error_json(&empty_out.stderr);
    assert_eq!(empty_err.get("exitCode"), Some(&JsonValue::Int(2)));
    assert_eq!(
        empty_err.get("kind"),
        Some(&JsonValue::String("empty_input".to_string()))
    );

    // Unsupported codec `--decompress zstd` -> exit 3 (invalid_config)
    let codec_out = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--decompress",
            "zstd",
            "--input",
        ])
        .arg(gzip_fixture("sample.fa.gz"))
        .output()
        .unwrap();
    assert_eq!(codec_out.status.code(), Some(3));
    assert!(codec_out.stdout.is_empty());
    let codec_err = parse_error_json(&codec_out.stderr);
    assert_eq!(codec_err.get("exitCode"), Some(&JsonValue::Int(3)));
    assert_eq!(
        codec_err.get("kind"),
        Some(&JsonValue::String("invalid_config".to_string()))
    );

    // Unsupported codec on run-recipe -> exit 3 (invalid_config)
    let recipe_codec_out = moonwater_bin()
        .arg("run-recipe")
        .arg(recipe_path("bed-merge-and-stats.json"))
        .args(["--decompress", "zstd", "--input"])
        .arg(gzip_fixture("bgzf-multi.bed.gz"))
        .output()
        .unwrap();
    assert_eq!(recipe_codec_out.status.code(), Some(3));
    let recipe_codec_err = parse_error_json(&recipe_codec_out.stderr);
    assert_eq!(
        recipe_codec_err.get("kind"),
        Some(&JsonValue::String("invalid_config".to_string()))
    );

    // Combining `--decompress gzip` with `moonwater.gzip-decompress` -> exit 3
    let self_out = moonwater_bin()
        .args([
            "run",
            "moonwater.gzip-decompress",
            "--config",
            "{}",
            "--decompress",
            "gzip",
            "--input",
        ])
        .arg(gzip_fixture("sample.fa.gz"))
        .output()
        .unwrap();
    assert_eq!(self_out.status.code(), Some(3));
    assert!(self_out.stdout.is_empty());
    let self_err = parse_error_json(&self_out.stderr);
    assert_eq!(
        self_err.get("kind"),
        Some(&JsonValue::String("invalid_config".to_string()))
    );
    let self_msg = self_err
        .get("message")
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    assert!(
        self_msg.contains("cannot combine --decompress gzip with moonwater.gzip-decompress"),
        "unexpected message: {self_msg}"
    );
}

#[test]
fn opt_in_decompress_enforces_max_output_bytes_and_never_leaks_partial_output() {
    // Bomb guard `--max-output-bytes 10` on 36-byte decompressed sample.fa.gz -> exit 4
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let out_file = std::env::temp_dir().join(format!("moonwater-gzip-boundary-{unique}.out"));
    let _ = std::fs::remove_file(&out_file);

    let bomb_out = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--decompress",
            "gzip",
            "--max-output-bytes",
            "10",
            "--input",
        ])
        .arg(gzip_fixture("sample.fa.gz"))
        .arg("--output")
        .arg(&out_file)
        .output()
        .unwrap();

    assert_eq!(bomb_out.status.code(), Some(4));
    assert!(bomb_out.stdout.is_empty());
    assert!(
        !out_file.exists(),
        "output file must not be created when decompression fails"
    );
    let bomb_err = parse_error_json(&bomb_out.stderr);
    assert_eq!(bomb_err.get("exitCode"), Some(&JsonValue::Int(4)));
    assert_eq!(
        bomb_err.get("kind"),
        Some(&JsonValue::String("output_too_large".to_string()))
    );

    // Corrupt CRC / truncated / trailing garbage must fail with exit 2 and emit zero stdout
    for bad_fixture in [
        "invalid-corrupt-crc.gz",
        "invalid-truncated.gz",
        "invalid-trailing-garbage.gz",
    ] {
        let out = moonwater_bin()
            .args([
                "run",
                "moonwater.seq-filter",
                "--config",
                r#"{"format":"fasta","lineWidth":0,"maxLength":1000,"maxNBases":1000,"minLength":0}"#,
                "--decompress",
                "gzip",
                "--input",
            ])
            .arg(gzip_fixture(bad_fixture))
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {bad_fixture}"
        );
        assert!(
            out.stdout.is_empty(),
            "corrupt gzip `{bad_fixture}` leaked partial stdout: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
        let err = parse_error_json(&out.stderr);
        assert_eq!(
            err.get("kind"),
            Some(&JsonValue::String("invalid_gzip".to_string()))
        );
    }

    // Stdin streaming with --decompress gzip works end-to-end
    let gz_bytes = std::fs::read(gzip_fixture("sample.fa.gz")).unwrap();
    let mut stdin_child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--decompress",
            "gzip",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    stdin_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&gz_bytes)
        .unwrap();
    let stdin_out = stdin_child.wait_with_output().unwrap();
    assert!(stdin_out.status.success());
    assert!(std::str::from_utf8(&stdin_out.stdout)
        .unwrap()
        .contains("\"totalBases\":16"));

    // Usage documents --decompress
    let help_out = moonwater_bin().arg("--help").output().unwrap();
    assert!(help_out.status.success());
    let help_text = std::str::from_utf8(&help_out.stdout).unwrap();
    assert!(help_text.contains("--decompress <CODEC>"));
}
