//! Integration tests for Single-Pass 1-to-N Fan-Out ("Tee") Recipes (ADR-0009).
//!
//! Covers:
//! - Exact byte-for-byte equivalence across default streaming, tight backpressure
//!   (`64 B × 2`), sequential buffered oracle, and independent branch runs on >2 MiB FASTQ.
//! - Composition with `--decompress gzip`, `--threads 4`, and `--receipt` + `verify-receipt`.
//! - Downstream sink failure cancellation (zero deadlock, exact root-cause exit code).
//! - Upstream failure precedence (malformed FASTQ mid-stream).
//! - Validation rejections (diamond / fan-in DAG, non-JSON raw `bytes` sink,
//!   config-mismatched FASTA -> `seq-qual.reads`).

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};
use moonwater_cli::registry::{
    check_recipe, find_tool, plan_recipe_waves, run_recipe, run_recipe_buffered,
    run_recipe_with_pipe, run_tool, validated_recipe_json, ExecLimits, RecipeEdgeFlowKind,
    EXIT_CONFIG, EXIT_INPUT, EXIT_LIMIT,
};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn load_recipe(rel_path: &str) -> moonwater_cli::registry::ValidatedRecipe {
    let text = std::fs::read_to_string(repo_root().join(rel_path)).expect("read recipe json");
    check_recipe(&text).expect("validate recipe")
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// Deterministic synthetic FASTQ generator (~2.3 MiB when `records = 7_500`, `seq_len = 150`).
fn make_synthetic_fastq(records: usize, seq_len: usize) -> Vec<u8> {
    let bases = b"ACGTACGTACGTTGCATGCAACGTN";
    let quals = b"IIIIIIIIIIHHHHH?????55555!!!!!";
    let mut out = Vec::with_capacity(records * (seq_len * 2 + 24));
    for r in 0..records {
        out.extend_from_slice(format!("@read_{r}\n").as_bytes());
        for i in 0..seq_len {
            out.push(bases[(r * 7 + i * 3) % bases.len()]);
        }
        out.extend_from_slice(b"\n+\n");
        for i in 0..seq_len {
            out.push(quals[(r * 5 + i) % quals.len()]);
        }
        out.push(b'\n');
    }
    out
}

/// Minimal zero-dependency RFC 1952 gzip encoder using DEFLATE stored blocks
/// so CLI `--decompress gzip` tests stay completely offline and portable.
fn gzip_stored(data: &[u8]) -> Vec<u8> {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc = !crc;

    let mut out = Vec::with_capacity(data.len() + 64);
    // RFC 1952 header: ID1, ID2, CM=8 (deflate), FLG=0, MTIME=0, XFL=0, OS=255.
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff]);

    if data.is_empty() {
        out.push(0x01); // BFINAL=1, BTYPE=00 (stored)
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let chunks: Vec<&[u8]> = data.chunks(65_535).collect();
        for (idx, chunk) in chunks.iter().enumerate() {
            let is_last = idx + 1 == chunks.len();
            out.push(if is_last { 0x01 } else { 0x00 });
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }

    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// Independent branch oracle: runs `seq-filter` once and feeds its bytes into
/// `seq-stats`, `seq-qual`, and `seq-kmer` separately, then assembles the
/// ADR-0009 canonical JSON bundle.
fn run_independent_fastq_qc_oracle(fastq: &[u8], limits: &ExecLimits) -> Vec<u8> {
    let filter = find_tool("moonwater.seq-filter@1.0.0").unwrap();
    let stats = find_tool("moonwater.seq-stats@1.0.0").unwrap();
    let qual = find_tool("moonwater.seq-qual@1.0.0").unwrap();
    let kmer = find_tool("moonwater.seq-kmer@1.0.0").unwrap();

    let filter_cfg =
        br#"{"format":"fastq","lineWidth":0,"maxLength":1000000000,"maxNBases":1000000000,"minLength":1}"#;
    let stats_cfg = br#"{"format":"fastq"}"#;
    let qual_cfg = br#"{"encoding":"phred33"}"#;
    let kmer_cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fastq","k":4,"minCount":2}"#;

    let mut filtered = Vec::new();
    run_tool(
        filter,
        filter_cfg,
        Cursor::new(fastq),
        &mut filtered,
        limits,
    )
    .unwrap();

    let mut stats_out = Vec::new();
    run_tool(
        stats,
        stats_cfg,
        Cursor::new(&filtered),
        &mut stats_out,
        limits,
    )
    .unwrap();

    let mut qual_out = Vec::new();
    run_tool(
        qual,
        qual_cfg,
        Cursor::new(&filtered),
        &mut qual_out,
        limits,
    )
    .unwrap();

    let mut kmer_out = Vec::new();
    run_tool(
        kmer,
        kmer_cfg,
        Cursor::new(&filtered),
        &mut kmer_out,
        limits,
    )
    .unwrap();

    let mut outputs = BTreeMap::new();
    outputs.insert(
        "kmer".to_string(),
        parse_json(std::str::from_utf8(&kmer_out).unwrap()).unwrap(),
    );
    outputs.insert(
        "qual".to_string(),
        parse_json(std::str::from_utf8(&qual_out).unwrap()).unwrap(),
    );
    outputs.insert(
        "stats".to_string(),
        parse_json(std::str::from_utf8(&stats_out).unwrap()).unwrap(),
    );

    let mut recipe_ref = BTreeMap::new();
    recipe_ref.insert(
        "id".to_string(),
        JsonValue::String("moonwater.fastq-qc-bundle".to_string()),
    );
    recipe_ref.insert(
        "version".to_string(),
        JsonValue::String("1.0.0".to_string()),
    );

    let mut root = BTreeMap::new();
    root.insert("outputs".to_string(), JsonValue::Object(outputs));
    root.insert("recipe".to_string(), JsonValue::Object(recipe_ref));
    root.insert(
        "schemaVersion".to_string(),
        JsonValue::String("1".to_string()),
    );

    let mut canonical = JsonValue::Object(root).to_canonical_string();
    canonical.push('\n');
    canonical.into_bytes()
}

#[test]
fn fastq_qc_bundle_multi_mb_matches_buffered_and_independent_branches_byte_for_byte() {
    let recipe = load_recipe("recipes/fastq-qc-bundle.json");
    assert!(!recipe.is_linear());
    assert_eq!(recipe.ordered_steps.len(), 4);
    assert_eq!(recipe.sink_indices(), vec![1, 2, 3]);

    let report = parse_json(&validated_recipe_json(&recipe)).expect("valid check-recipe JSON");
    let report_obj = report.as_object().unwrap();
    assert_eq!(
        report_obj.get("topology").and_then(JsonValue::as_str),
        Some("fanout")
    );
    assert_eq!(
        report_obj.get("composition").and_then(JsonValue::as_str),
        Some("compatible")
    );

    // >2 MiB synthetic FASTQ
    let fastq = make_synthetic_fastq(7_500, 150);
    assert!(
        fastq.len() > 2 * 1024 * 1024,
        "expected >2 MiB FASTQ, got {} B",
        fastq.len()
    );
    let limits = ExecLimits::default();

    let expected_independent = run_independent_fastq_qc_oracle(&fastq, &limits);

    let mut buffered = Vec::new();
    run_recipe_buffered(&recipe, Cursor::new(&fastq), &mut buffered, &limits)
        .expect("buffered fan-out execution");
    assert_eq!(
        buffered, expected_independent,
        "buffered fan-out output diverged from independent branch oracle"
    );

    let mut streamed_default = Vec::new();
    run_recipe(&recipe, Cursor::new(&fastq), &mut streamed_default, &limits)
        .expect("default streaming fan-out execution");
    assert_eq!(
        streamed_default, expected_independent,
        "default streaming fan-out diverged from independent branch oracle"
    );

    // Artificially tiny 64 B × 2 = 128 B fan-out pipe forces tens of thousands
    // of bounded backpressure handoffs across all 3 sinks simultaneously.
    let mut streamed_tiny = Vec::new();
    run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fastq),
        &mut streamed_tiny,
        &limits,
        64,
        2,
    )
    .expect("tight 64B x 2 fan-out execution");
    assert_eq!(
        streamed_tiny, expected_independent,
        "tight backpressure fan-out diverged from independent branch oracle"
    );

    // Compose with Layer 2 intra-tool threads (--threads 4).
    let limits_t4 = ExecLimits {
        threads: 4,
        ..ExecLimits::default()
    };
    let mut streamed_t4 = Vec::new();
    run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fastq),
        &mut streamed_t4,
        &limits_t4,
        64,
        2,
    )
    .expect("tight fan-out with threads=4");
    assert_eq!(
        streamed_t4, expected_independent,
        "threads=4 fan-out diverged from independent branch oracle"
    );
}

#[test]
fn cli_fanout_recipe_composes_with_decompress_gzip_threads_and_receipt_verification() {
    let dir = unique_temp_dir("moonwater-fanout-cli");
    let recipe_file = repo_root().join("recipes/fastq-qc-bundle.json");
    let fastq = make_synthetic_fastq(1_500, 120);
    let fastq_gz = gzip_stored(&fastq);

    let plain_path = dir.join("reads.fq");
    let gz_path = dir.join("reads.fq.gz");
    let out_plain_path = dir.join("bundle-plain.json");
    let out_gz_path = dir.join("bundle-gz.json");
    let receipt_path = dir.join("bundle-gz.receipt.json");

    std::fs::write(&plain_path, &fastq).unwrap();
    std::fs::write(&gz_path, &fastq_gz).unwrap();

    // 1. check-recipe --json reports topology=fanout.
    let check = moonwater_bin()
        .args(["check-recipe", recipe_file.to_str().unwrap(), "--json"])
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
            .unwrap()
            .get("topology")
            .and_then(JsonValue::as_str),
        Some("fanout")
    );

    // 2. run-recipe on plain FASTQ.
    let run_plain = moonwater_bin()
        .args([
            "run-recipe",
            recipe_file.to_str().unwrap(),
            "--input",
            plain_path.to_str().unwrap(),
            "--output",
            out_plain_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_plain.status.success(),
        "plain run-recipe failed: {}",
        String::from_utf8_lossy(&run_plain.stderr)
    );

    // 3. Single-pass run-recipe with --decompress gzip --threads 4 --receipt!
    let run_gz = moonwater_bin()
        .args([
            "run-recipe",
            recipe_file.to_str().unwrap(),
            "--decompress",
            "gzip",
            "--threads",
            "4",
            "--input",
            gz_path.to_str().unwrap(),
            "--output",
            out_gz_path.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_gz.status.success(),
        "gzip run-recipe failed: {}",
        String::from_utf8_lossy(&run_gz.stderr)
    );

    let plain_bytes = std::fs::read(&out_plain_path).unwrap();
    let gz_bytes = std::fs::read(&out_gz_path).unwrap();
    assert_eq!(plain_bytes, gz_bytes);
    assert!(plain_bytes.ends_with(b"\n"));

    // Verify canonical bundle schema keys.
    let bundle = parse_json(std::str::from_utf8(&gz_bytes).unwrap()).unwrap();
    let obj = bundle.as_object().unwrap();
    assert_eq!(
        obj.get("schemaVersion").and_then(JsonValue::as_str),
        Some("1")
    );
    let outputs = obj.get("outputs").and_then(JsonValue::as_object).unwrap();
    let keys: Vec<&str> = outputs.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["kmer", "qual", "stats"]);

    // 4. Verify provenance receipt with `moonwater verify-receipt`.
    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_file.to_str().unwrap(),
            "--input",
            gz_path.to_str().unwrap(),
            "--output",
            out_gz_path.to_str().unwrap(),
            "--threads",
            "4",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let verify_json = parse_json(std::str::from_utf8(&verify.stdout).unwrap()).unwrap();
    assert_eq!(
        verify_json.as_object().unwrap().get("verified"),
        Some(&JsonValue::Bool(true))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn downstream_kmer_limit_failure_cancels_fanout_without_deadlock_and_returns_exact_exit_limit() {
    let recipe = load_recipe("recipes/fastq-qc-bundle.json");
    // Large multi-MB stream through tiny 64 B × 2 pipes while `kmer` fails
    // almost immediately with `max_distinct_kmers = 2` (EXIT_LIMIT = 4).
    let fastq = make_synthetic_fastq(4_000, 150);
    let limits = ExecLimits {
        max_distinct_kmers: 2,
        ..ExecLimits::default()
    };

    let expected_err = run_recipe_buffered(&recipe, Cursor::new(&fastq), &mut Vec::new(), &limits)
        .expect_err("buffered should fail with too_many_distinct_kmers");
    assert_eq!(expected_err.exit_code, EXIT_LIMIT);
    assert_eq!(expected_err.kind, "too_many_distinct_kmers");

    let actual_err = run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fastq),
        &mut Vec::new(),
        &limits,
        64,
        2,
    )
    .expect_err("streaming fan-out must surface kmer's EXIT_LIMIT without deadlock");
    assert_eq!(actual_err, expected_err);
}

#[test]
fn downstream_qual_phred_error_cancels_fanout_without_deadlock() {
    // Custom fan-out recipe identical to fastq-qc-bundle except `qual` expects phred64,
    // which rejects Phred+33 quality bytes mid-stream while `stats` and `kmer` keep running.
    let phred64_recipe_json = r#"{
        "ref": {"id": "test.fastq-qc-phred64", "version": "1.0.0"},
        "steps": [
            {
                "id": "filter",
                "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"},
                "config": {"format": "fastq", "lineWidth": 0, "maxLength": 1000000000, "maxNBases": 1000000000, "minLength": 1}
            },
            {
                "id": "stats",
                "tool": {"id": "moonwater.seq-stats", "version": "1.0.0"},
                "config": {"format": "fastq"}
            },
            {
                "id": "qual",
                "tool": {"id": "moonwater.seq-qual", "version": "1.0.0"},
                "config": {"encoding": "phred64"}
            },
            {
                "id": "kmer",
                "tool": {"id": "moonwater.seq-kmer", "version": "1.0.0"},
                "config": {"alphabet": "dna", "ambiguousBasePolicy": "skip", "canonical": true, "format": "fastq", "k": 4, "minCount": 2}
            }
        ],
        "edges": [
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "stats", "toPort": "sequences"},
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "qual", "toPort": "reads"},
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "kmer", "toPort": "sequences"}
        ]
    }"#;
    let recipe = check_recipe(phred64_recipe_json).expect("valid phred64 fan-out recipe");
    let fastq = make_synthetic_fastq(2_500, 120);
    let limits = ExecLimits::default();

    let expected_err = run_recipe_buffered(&recipe, Cursor::new(&fastq), &mut Vec::new(), &limits)
        .expect_err("buffered should reject phred33 bytes under phred64");
    assert_eq!(expected_err.exit_code, EXIT_INPUT);

    let actual_err = run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fastq),
        &mut Vec::new(),
        &limits,
        64,
        2,
    )
    .expect_err("streaming fan-out must surface qual's EXIT_INPUT without deadlock");
    assert_eq!(actual_err, expected_err);
}

#[test]
fn upstream_malformed_fastq_mid_stream_takes_precedence_over_all_sinks() {
    let recipe = load_recipe("recipes/fastq-qc-bundle.json");
    // Valid prefix large enough to fill multiple 64 B × 2 chunks, followed by a
    // malformed FASTQ record (length mismatch between sequence and quality).
    let mut fastq = make_synthetic_fastq(300, 80);
    fastq.extend_from_slice(b"@bad_len\nACGTACGT\n+\nIII\n");
    let limits = ExecLimits::default();

    let expected_err = run_recipe_buffered(&recipe, Cursor::new(&fastq), &mut Vec::new(), &limits)
        .expect_err("buffered should reject malformed FASTQ");
    assert_eq!(expected_err.exit_code, EXIT_INPUT);

    let actual_err = run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fastq),
        &mut Vec::new(),
        &limits,
        64,
        2,
    )
    .expect_err("streaming fan-out must report upstream filter's EXIT_INPUT");
    assert_eq!(actual_err, expected_err);
}

#[test]
fn check_recipe_rejects_diamond_dag_bytes_fanout_sink_and_fasta_to_qual() {
    // 1. Two edges bound to the same single input port (`join.sequences`) must be rejected
    // (ADR-0011 allows valid diamonds targeting distinct ports, but forbids duplicate port bindings).
    let duplicate_port_binding = r#"{
        "ref": {"id": "bad.duplicate-port", "version": "1.0.0"},
        "steps": [
            {"id": "filter", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 1000, "maxNBases": 10, "minLength": 1}},
            {"id": "left", "tool": {"id": "moonwater.seq-revcomp", "version": "1.0.0"}, "config": {"alphabet": "dna", "format": "fasta", "lineWidth": 0, "unknownBytePolicy": "reject"}},
            {"id": "right", "tool": {"id": "moonwater.seq-revcomp", "version": "1.0.0"}, "config": {"alphabet": "dna", "format": "fasta", "lineWidth": 0, "unknownBytePolicy": "reject"}},
            {"id": "join", "tool": {"id": "moonwater.seq-stats", "version": "1.0.0"}, "config": {"format": "fasta"}}
        ],
        "edges": [
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "left", "toPort": "sequences"},
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "right", "toPort": "sequences"},
            {"fromStep": "left", "fromPort": "revcomp", "toStep": "join", "toPort": "sequences"},
            {"fromStep": "right", "fromPort": "revcomp", "toStep": "join", "toPort": "sequences"}
        ]
    }"#;
    let err =
        check_recipe(duplicate_port_binding).expect_err("duplicate port binding must be rejected");
    assert_eq!(err.exit_code, EXIT_CONFIG);
    assert_eq!(err.kind, "incompatible_recipe");
    assert!(
        err.message.contains("bound multiple times"),
        "unexpected duplicate port error: {}",
        err.message
    );

    // 2. Multi-sink fan-out where one terminal sink emits raw `bytes` (seq-revcomp).
    let bytes_sink = r#"{
        "ref": {"id": "bad.bytes-sink", "version": "1.0.0"},
        "steps": [
            {"id": "filter", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 1000, "maxNBases": 10, "minLength": 1}},
            {"id": "rc", "tool": {"id": "moonwater.seq-revcomp", "version": "1.0.0"}, "config": {"alphabet": "dna", "format": "fasta", "lineWidth": 0, "unknownBytePolicy": "reject"}},
            {"id": "stats", "tool": {"id": "moonwater.seq-stats", "version": "1.0.0"}, "config": {"format": "fasta"}}
        ],
        "edges": [
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "rc", "toPort": "sequences"},
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "stats", "toPort": "sequences"}
        ]
    }"#;
    let err_bytes = check_recipe(bytes_sink).expect_err("raw bytes fan-out sink must be rejected");
    assert_eq!(err_bytes.exit_code, EXIT_CONFIG);
    assert!(err_bytes.message.contains("raw `bytes`"));

    // 3. FASTA seq-filter wired into FASTQ-only seq-qual.reads must be rejected.
    let fasta_to_qual = r#"{
        "ref": {"id": "bad.fasta-qual", "version": "1.0.0"},
        "steps": [
            {"id": "filter", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 1000, "maxNBases": 10, "minLength": 1}},
            {"id": "qual", "tool": {"id": "moonwater.seq-qual", "version": "1.0.0"}, "config": {"encoding": "phred33"}}
        ],
        "edges": [
            {"fromStep": "filter", "fromPort": "filtered", "toStep": "qual", "toPort": "reads"}
        ]
    }"#;
    let err_fasta =
        check_recipe(fasta_to_qual).expect_err("FASTA seq-filter -> seq-qual must be rejected");
    assert_eq!(err_fasta.exit_code, EXIT_CONFIG);
    assert!(err_fasta.message.contains("incompatible edge"));
}

#[test]
fn fastq_qc_bundle_wave_plan_is_single_wave_streaming_tree() {
    let recipe = load_recipe("recipes/fastq-qc-bundle.json");
    let plan = plan_recipe_waves(&recipe);
    assert_eq!(plan.num_waves, 1);
    assert!(plan.wave_of_step.iter().all(|&w| w == 0));
    assert!(plan
        .edge_kinds
        .iter()
        .all(|&k| k == RecipeEdgeFlowKind::StreamEdge));
}
