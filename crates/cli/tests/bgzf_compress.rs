//! End-to-end integration tests for `moonwater.bgzf-compress` across CLI,
//! receipts, vendoring, `moonwater-gzip-decompress` round-trips, and recipes.

#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "moonwater-bgzf-cli-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn cli_run_bgzf_compress_matches_goldens_and_rejects_invalid_config() {
    let fx = repo_root().join("crates/bgzf-compress/fixtures");
    let sample_fa = fx.join("sample.fa");
    let expected_fa_bgz = std::fs::read(fx.join("expected-sample-fa.bgz")).unwrap();
    let sample_bed = fx.join("sample.bed");
    let expected_bed_gz = std::fs::read(fx.join("expected-sample-bed.gz")).unwrap();
    let empty_txt = fx.join("empty.txt");
    let expected_empty_bgz = std::fs::read(fx.join("expected-empty.bgz")).unwrap();

    // Default `{}` resolves to BGZF level 6.
    let out_default = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            "{}",
            "--input",
            sample_fa.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out_default.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_default.stderr)
    );
    assert_eq!(out_default.stdout, expected_fa_bgz);

    // Explicit gzip mode level 6.
    let out_gz = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            r#"{"format":"gzip","compressionLevel":6}"#,
            "--input",
            sample_bed.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out_gz.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_gz.stderr)
    );
    assert_eq!(out_gz.stdout, expected_bed_gz);

    // Empty input emits canonical 28-byte BGZF EOF block.
    let out_empty = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            r#"{"format":"bgzf","compressionLevel":6}"#,
            "--input",
            empty_txt.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out_empty.status.success());
    assert_eq!(out_empty.stdout, expected_empty_bgz);

    // Out-of-range compressionLevel -> exit 3, structured invalid_config JSON.
    let bad = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            r#"{"format":"bgzf","compressionLevel":10}"#,
            "--input",
            sample_fa.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(3));
    let err_json = parse_json(std::str::from_utf8(&bad.stderr).unwrap().trim()).unwrap();
    let obj = err_json.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bgzf-compress")
    );
}

#[test]
fn cli_bgzf_compress_receipt_and_verify_receipt_succeed() {
    let tmp = TempDir::new("receipt");
    let fx = repo_root().join("crates/bgzf-compress/fixtures");
    let input_path = fx.join("sample.fa");
    let output_path = tmp.path.join("sample.fa.bgz");
    let receipt_path = tmp.path.join("receipt.json");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            r#"{"format":"bgzf","compressionLevel":6}"#,
            "--input",
            input_path.to_str().unwrap(),
            "--output",
            output_path.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input",
            input_path.to_str().unwrap(),
            "--output",
            output_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let verified = parse_json(std::str::from_utf8(&verify.stdout).unwrap()).unwrap();
    assert_eq!(
        verified.as_object().and_then(|o| o.get("verified")),
        Some(&JsonValue::Bool(true))
    );
}

#[test]
fn cli_vendor_bgzf_compress_emits_standalone_path_crate() {
    let tmp = TempDir::new("vendor");
    let out_dir = tmp.path.join("vendored");

    let res = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bgzf-compress",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "vendor failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let parsed = parse_json(std::str::from_utf8(&res.stdout).unwrap()).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bgzf-compress@0.1.0")
    );
    assert_eq!(
        obj.get("layout").and_then(JsonValue::as_str),
        Some("path-crates")
    );
    assert_eq!(obj.get("externalDependencies"), Some(&JsonValue::Int(1)));
    assert!(out_dir.join("moonwater-bgzf-compress/Cargo.toml").is_file());
    assert!(out_dir.join("moonwater-bgzf-compress/src/lib.rs").is_file());

    let cargo_toml =
        std::fs::read_to_string(out_dir.join("moonwater-bgzf-compress/Cargo.toml")).unwrap();
    assert!(!cargo_toml.contains("[[bin]]"));
    assert!(cargo_toml.contains("edition = \"2021\""));
    assert!(cargo_toml.contains("flate2"));
}

#[test]
fn roundtrip_against_moonwater_gzip_decompress_across_formats_levels_and_incompressible() {
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let mut random_payload = Vec::with_capacity(140_000);
    while random_payload.len() < 140_000 {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        random_payload.extend_from_slice(&z.to_le_bytes());
    }
    random_payload.truncate(140_000);

    let payloads: &[&[u8]] = &[b"", b">c1\nACGTACGT\n>c2\nTTGGCCAA\n", &random_payload];

    for payload in payloads {
        for format in [
            moonwater_bgzf_compress::Format::Bgzf,
            moonwater_bgzf_compress::Format::Gzip,
        ] {
            for level in [0, 1, 6, 9] {
                let cfg = moonwater_bgzf_compress::Config {
                    format,
                    compression_level: level,
                };
                let (compressed, _) =
                    moonwater_bgzf_compress::compress_to_vec(payload, &cfg).unwrap();
                let (decompressed, _) = moonwater_gzip_decompress::decompress_to_vec(
                    &compressed,
                    &moonwater_gzip_decompress::Config::default(),
                    &moonwater_gzip_decompress::Limits::default(),
                )
                .unwrap();
                assert_eq!(
                    decompressed.as_slice(),
                    *payload,
                    "round-trip mismatch for format={format:?} level={level} len={}",
                    payload.len()
                );
            }
        }
    }
}

#[test]
fn recipe_pipe_seq_filter_to_bgzf_compress_to_gzip_decompress_roundtrips() {
    let tmp = TempDir::new("recipe");
    let recipe_path = tmp.path.join("filter-compress-decompress.json");
    let recipe_json = r#"{
  "ref": { "id": "moonwater.test-filter-bgzf-roundtrip", "version": "0.1.0" },
  "name": "Filter -> BGZF compress -> Gzip decompress",
  "maturity": "experimental",
  "composition": "compatible",
  "compositionReason": "seq-filter bytes@1 upcasts to bgzf-compress semantic.io.raw-bytes, whose semantic.io.gzip-stream matches gzip-decompress.",
  "scientificValidation": "not-provided",
  "steps": [
    {
      "id": "filter",
      "tool": { "id": "moonwater.seq-filter", "version": "0.1.0" },
      "config": {
        "format": "fasta",
        "lineWidth": 0,
        "maxLength": 1000000000,
        "maxNBases": 2,
        "minLength": 5
      }
    },
    {
      "id": "compress",
      "tool": { "id": "moonwater.bgzf-compress", "version": "0.1.0" },
      "config": { "format": "bgzf", "compressionLevel": 6 }
    },
    {
      "id": "decompress",
      "tool": { "id": "moonwater.gzip-decompress", "version": "0.1.0" },
      "config": {}
    }
  ],
  "edges": [
    {
      "fromStep": "filter",
      "fromPort": "filtered",
      "toStep": "compress",
      "toPort": "uncompressed"
    },
    {
      "fromStep": "compress",
      "fromPort": "compressed",
      "toStep": "decompress",
      "toPort": "compressed"
    }
  ]
}
"#;
    std::fs::write(&recipe_path, recipe_json).unwrap();

    // 1. Structural check-recipe must succeed.
    let check = moonwater_bin()
        .args(["check-recipe", recipe_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "check-recipe failed: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let check_json = parse_json(std::str::from_utf8(&check.stdout).unwrap()).unwrap();
    assert_eq!(
        check_json
            .as_object()
            .and_then(|o| o.get("composition"))
            .and_then(JsonValue::as_str),
        Some("compatible")
    );

    // 2. run-recipe pipes seq-filter -> bgzf-compress -> gzip-decompress and recovers exact filtered FASTA.
    let input_fasta = b">short\nACG\n>keep1\nACGTACGT\n>keep2\nTTGGCCAA\n";
    let expected_filtered = b">keep1\nACGTACGT\n>keep2\nTTGGCCAA\n";

    let mut child = moonwater_bin()
        .args(["run-recipe", recipe_path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(input_fasta)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "run-recipe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, expected_filtered);
}
