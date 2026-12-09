//! Integration tests for bounded streaming recipe execution and backpressure
//! (ADR-0005).

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::io::Cursor;
use std::path::PathBuf;

use moonwater_cli::registry::{
    check_recipe, run_recipe, run_recipe_buffered, run_recipe_with_pipe, ExecLimits, EXIT_INPUT,
    EXIT_LIMIT,
};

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

/// Deterministic synthetic FASTA generator (~2.5 MiB when `records = 2500`, `len = 1000`).
fn make_synthetic_fasta(records: usize, seq_len: usize) -> Vec<u8> {
    let bases = b"ACGTACGTACGTTGCATGCAACGT";
    let mut out = Vec::with_capacity(records * (seq_len + 20));
    for r in 0..records {
        out.extend_from_slice(format!(">rec_{r}\n").as_bytes());
        for i in 0..seq_len {
            let b = bases[(r * 7 + i) % bases.len()];
            out.push(b);
        }
        out.push(b'\n');
    }
    out
}

/// Deterministic synthetic BED3 generator with overlapping + disjoint intervals.
fn make_synthetic_bed(records: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(records * 24);
    for r in 0..records {
        let chrom = if r % 2 == 0 { "chr1" } else { "chr2" };
        let start = (r as u64 / 2) * 10;
        let end = start + if r % 3 == 0 { 15 } else { 8 };
        out.extend_from_slice(format!("{chrom}\t{start}\t{end}\n").as_bytes());
    }
    out
}

/// Deterministic synthetic VCF 4.2 generator covering PASS/LowQual, biallelic/multiallelic, and QUAL boundaries.
fn make_synthetic_vcf(records: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(records * 56 + 128);
    out.extend_from_slice(
        b"##fileformat=VCFv4.2\n\
          ##source=moonwater-streaming-test\n\
          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
    );
    let alts = ["G", "T", "G,A", "AT", "."];
    let quals = ["50.5", "29.9999999999999999", "3e1", ".", "12"];
    let filters = ["PASS", "PASS", "LowQual", "PASS"];
    for r in 0..records {
        let chrom = match r % 3 {
            0 => "chr1",
            1 => "chr2",
            _ => "chr10",
        };
        let pos = r + 1;
        let alt = alts[r % alts.len()];
        let qual = quals[r % quals.len()];
        let flt = filters[r % filters.len()];
        out.extend_from_slice(
            format!("{chrom}\t{pos}\t.\tA\t{alt}\t{qual}\t{flt}\t.\tGT\t0/1\n").as_bytes(),
        );
    }
    out
}

#[test]
fn streaming_matches_buffered_bit_for_bit_across_all_curated_recipes() {
    let fasta_recipes = [
        "recipes/filter-and-stats.json",
        "recipes/filter-and-kmer.json",
        "recipes/filter-revcomp-stats.json",
    ];
    let fasta = make_synthetic_fasta(400, 250);
    let limits = ExecLimits::default();

    for path in fasta_recipes {
        let recipe = load_recipe(path);

        let mut expected = Vec::new();
        run_recipe_buffered(&recipe, Cursor::new(&fasta), &mut expected, &limits)
            .unwrap_or_else(|e| panic!("buffered {path} failed: {e:?}"));

        // Default 64 KiB x 16 bounded edge pipe.
        let mut streamed_default = Vec::new();
        run_recipe(&recipe, Cursor::new(&fasta), &mut streamed_default, &limits)
            .unwrap_or_else(|e| panic!("default streaming {path} failed: {e:?}"));
        assert_eq!(
            streamed_default, expected,
            "default streaming output diverged from buffered for {path}"
        );

        // Artificially tiny 64 B x 2 = 128 B pipe forces thousands of backpressure cycles.
        let mut streamed_tiny = Vec::new();
        run_recipe_with_pipe(
            &recipe,
            Cursor::new(&fasta),
            &mut streamed_tiny,
            &limits,
            64,
            2,
        )
        .unwrap_or_else(|e| panic!("tiny-pipe streaming {path} failed: {e:?}"));
        assert_eq!(
            streamed_tiny, expected,
            "tiny-pipe streaming output diverged from buffered for {path}"
        );
    }

    // BED 2-step recipe under both default and tight backpressure.
    let bed_recipe = load_recipe("recipes/bed-merge-and-stats.json");
    let bed = make_synthetic_bed(1_500);
    let mut expected_bed = Vec::new();
    run_recipe_buffered(&bed_recipe, Cursor::new(&bed), &mut expected_bed, &limits)
        .expect("buffered bed recipe");

    let mut streamed_bed = Vec::new();
    run_recipe_with_pipe(
        &bed_recipe,
        Cursor::new(&bed),
        &mut streamed_bed,
        &limits,
        64,
        2,
    )
    .expect("tiny-pipe bed recipe");
    assert_eq!(streamed_bed, expected_bed);

    // VCF 2-step recipe under both default and tight backpressure.
    let vcf_recipe = load_recipe("recipes/vcf-filter-and-stats.json");
    let vcf = make_synthetic_vcf(1_500);
    let mut expected_vcf = Vec::new();
    run_recipe_buffered(&vcf_recipe, Cursor::new(&vcf), &mut expected_vcf, &limits)
        .expect("buffered vcf recipe");

    let mut streamed_vcf_default = Vec::new();
    run_recipe(
        &vcf_recipe,
        Cursor::new(&vcf),
        &mut streamed_vcf_default,
        &limits,
    )
    .expect("default streaming vcf recipe");
    assert_eq!(streamed_vcf_default, expected_vcf);

    let mut streamed_vcf_tiny = Vec::new();
    run_recipe_with_pipe(
        &vcf_recipe,
        Cursor::new(&vcf),
        &mut streamed_vcf_tiny,
        &limits,
        64,
        2,
    )
    .expect("tiny-pipe vcf recipe");
    assert_eq!(streamed_vcf_tiny, expected_vcf);
}

#[test]
fn streams_multi_megabyte_three_stage_pipeline_under_tight_backpressure() {
    let recipe = load_recipe("recipes/filter-revcomp-stats.json");
    // ~2.5 MiB FASTA streamed through 3 stages over 4 KiB x 2 = 8 KiB edge pipes.
    let fasta = make_synthetic_fasta(2_500, 1_000);
    assert!(fasta.len() > 2 * 1024 * 1024);
    let limits = ExecLimits::default();

    let mut expected = Vec::new();
    run_recipe_buffered(&recipe, Cursor::new(&fasta), &mut expected, &limits)
        .expect("buffered multi-MB");

    let mut actual = Vec::new();
    run_recipe_with_pipe(&recipe, Cursor::new(&fasta), &mut actual, &limits, 4096, 2)
        .expect("streamed multi-MB");

    assert_eq!(actual, expected);
}

#[test]
fn upstream_input_error_takes_precedence_over_downstream_stages() {
    let recipe = load_recipe("recipes/filter-revcomp-stats.json");
    // Valid prefix large enough to flush multiple chunks downstream, followed by
    // a FASTA `;` comment line that stage 0 (seq-filter / seqio) rejects.
    let mut fasta = make_synthetic_fasta(200, 100);
    fasta.extend_from_slice(b";unexpected_comment_line\nACGTACGT\n");
    let limits = ExecLimits::default();

    let mut buf_out = Vec::new();
    let expected_err = run_recipe_buffered(&recipe, Cursor::new(&fasta), &mut buf_out, &limits)
        .expect_err("buffered should reject malformed FASTA");
    assert_eq!(expected_err.exit_code, EXIT_INPUT);

    let mut stream_out = Vec::new();
    let actual_err = run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fasta),
        &mut stream_out,
        &limits,
        64,
        2,
    )
    .expect_err("streaming should reject malformed FASTA");
    assert_eq!(actual_err, expected_err);
}

#[test]
fn middle_stage_input_error_unblocks_upstream_producer_without_deadlock() {
    // Stage 0 (seq-filter) passes through `Z` bytes, while Stage 1 (seq-revcomp
    // with unknownBytePolicy=reject) rejects `Z`! Put a huge valid tail after the
    // bad record so Stage 0 is actively writing under tight backpressure when
    // Stage 1 aborts and drops Edge 0.
    let recipe = load_recipe("recipes/filter-revcomp-stats.json");
    let mut fasta = make_synthetic_fasta(10, 100);
    fasta.extend_from_slice(b">has_invalid_dna_byte\nACGTZACGT\n");
    fasta.extend_from_slice(&make_synthetic_fasta(2_000, 200));
    let limits = ExecLimits::default();

    let mut buf_out = Vec::new();
    let expected_err = run_recipe_buffered(&recipe, Cursor::new(&fasta), &mut buf_out, &limits)
        .expect_err("buffered should reject invalid DNA byte in stage 1");
    assert_eq!(expected_err.exit_code, EXIT_INPUT);

    let mut stream_out = Vec::new();
    let actual_err = run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fasta),
        &mut stream_out,
        &limits,
        64,
        2,
    )
    .expect_err("streaming should return stage 1 input error, not BrokenPipe");
    assert_eq!(actual_err, expected_err);
}

#[test]
fn downstream_limit_error_cancels_upstream_producer_and_reports_root_cause() {
    // Stage 0 (seq-filter) streams a large FASTA into a tiny 64 B x 2 pipe, while
    // Stage 1 (seq-kmer) fails immediately with `max_distinct_kmers = 2` (exit 4).
    // Stage 0 must unblock on BrokenPipe (no deadlock), and `run_recipe_with_pipe`
    // must report Stage 1's exact EXIT_LIMIT error rather than Stage 0's BrokenPipe.
    let recipe = load_recipe("recipes/filter-and-kmer.json");
    let fasta = make_synthetic_fasta(2_000, 200);
    let limits = ExecLimits {
        max_distinct_kmers: 2,
        ..ExecLimits::default()
    };

    let mut buf_out = Vec::new();
    let expected_err = run_recipe_buffered(&recipe, Cursor::new(&fasta), &mut buf_out, &limits)
        .expect_err("buffered should hit max_distinct_kmers limit");
    assert_eq!(expected_err.exit_code, EXIT_LIMIT);

    let mut stream_out = Vec::new();
    let actual_err = run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fasta),
        &mut stream_out,
        &limits,
        64,
        2,
    )
    .expect_err("streaming should hit max_distinct_kmers limit");
    assert_eq!(actual_err, expected_err);
}

#[test]
fn three_stage_downstream_limit_error_propagates_cancellation_through_middle_stage() {
    // Stage 2 (seq-stats) hits `max_records = 5` (exit 4) while Stage 0 (seq-filter)
    // and Stage 1 (seq-revcomp) are streaming 2,000 records through two 64 B x 2 pipes.
    // Both upstream stages must cleanly unblock on BrokenPipe and Stage 2's EXIT_LIMIT
    // must be returned verbatim.
    let recipe = load_recipe("recipes/filter-revcomp-stats.json");
    let fasta = make_synthetic_fasta(2_000, 200);
    let limits = ExecLimits {
        max_records: 5,
        ..ExecLimits::default()
    };

    let mut buf_out = Vec::new();
    let expected_err = run_recipe_buffered(&recipe, Cursor::new(&fasta), &mut buf_out, &limits)
        .expect_err("buffered should hit max_records limit");
    assert_eq!(expected_err.exit_code, EXIT_LIMIT);

    let mut stream_out = Vec::new();
    let actual_err = run_recipe_with_pipe(
        &recipe,
        Cursor::new(&fasta),
        &mut stream_out,
        &limits,
        64,
        2,
    )
    .expect_err("streaming should report stage 2 max_records limit");
    assert_eq!(actual_err, expected_err);
}

#[test]
fn layer1_bounded_pipes_compose_with_layer2_intra_tool_threads() {
    let fasta = make_synthetic_fasta(1_500, 500); // ~765 KiB across multiple 256 KiB batches
    let limits_t1 = ExecLimits::default();
    let limits_t4 = ExecLimits {
        threads: 4,
        ..ExecLimits::default()
    };

    for path in [
        "recipes/filter-and-stats.json",
        "recipes/filter-revcomp-stats.json",
        "recipes/filter-and-kmer.json",
    ] {
        let recipe = load_recipe(path);

        let mut buffered_t1 = Vec::new();
        run_recipe_buffered(&recipe, Cursor::new(&fasta), &mut buffered_t1, &limits_t1)
            .unwrap_or_else(|e| panic!("buffered t1 {path} failed: {e:?}"));

        let mut streamed_t4 = Vec::new();
        run_recipe(&recipe, Cursor::new(&fasta), &mut streamed_t4, &limits_t4)
            .unwrap_or_else(|e| panic!("streamed t4 {path} failed: {e:?}"));
        assert_eq!(
            streamed_t4, buffered_t1,
            "Layer 1 + Layer 2 threads=4 diverged from buffered t1 for {path}"
        );

        let mut tight_t4 = Vec::new();
        run_recipe_with_pipe(
            &recipe,
            Cursor::new(&fasta),
            &mut tight_t4,
            &limits_t4,
            64,
            2,
        )
        .unwrap_or_else(|e| panic!("tight-pipe t4 {path} failed: {e:?}"));
        assert_eq!(
            tight_t4, buffered_t1,
            "tight-pipe Layer 1 + Layer 2 threads=4 diverged from buffered t1 for {path}"
        );
    }

    // VCF 2-stage recipe (vcf-filter -> vcf-stats) with Layer 1 pipes + Layer 2 threads=4.
    let vcf = make_synthetic_vcf(12_000); // ~680 KiB across multiple 256 KiB batches
    let vcf_recipe = load_recipe("recipes/vcf-filter-and-stats.json");
    let mut vcf_buffered_t1 = Vec::new();
    run_recipe_buffered(
        &vcf_recipe,
        Cursor::new(&vcf),
        &mut vcf_buffered_t1,
        &limits_t1,
    )
    .expect("buffered t1 vcf-filter-and-stats");
    let mut vcf_streamed_t4 = Vec::new();
    run_recipe(
        &vcf_recipe,
        Cursor::new(&vcf),
        &mut vcf_streamed_t4,
        &limits_t4,
    )
    .expect("streamed t4 vcf-filter-and-stats");
    assert_eq!(vcf_streamed_t4, vcf_buffered_t1);
    let mut vcf_tight_t4 = Vec::new();
    run_recipe_with_pipe(
        &vcf_recipe,
        Cursor::new(&vcf),
        &mut vcf_tight_t4,
        &limits_t4,
        64,
        2,
    )
    .expect("tight-pipe t4 vcf-filter-and-stats");
    assert_eq!(vcf_tight_t4, vcf_buffered_t1);

    // Downstream limit cancellation under Layer 1 + Layer 2 threads=4 must unblock without deadlock.
    let rc_recipe = load_recipe("recipes/filter-revcomp-stats.json");
    let lim_cancel = ExecLimits {
        max_records: 5,
        threads: 4,
        ..ExecLimits::default()
    };
    let mut exp_buf = Vec::new();
    let exp_err = run_recipe_buffered(
        &rc_recipe,
        Cursor::new(&fasta),
        &mut exp_buf,
        &ExecLimits {
            max_records: 5,
            ..ExecLimits::default()
        },
    )
    .expect_err("buffered should hit max_records=5");
    let mut act_buf = Vec::new();
    let act_err = run_recipe_with_pipe(
        &rc_recipe,
        Cursor::new(&fasta),
        &mut act_buf,
        &lim_cancel,
        64,
        2,
    )
    .expect_err("streaming t4 should report max_records=5 without deadlock");
    assert_eq!(act_err, exp_err);

    // ExecLimits.threads == 0 must be rejected cleanly with EXIT_CONFIG.
    let bad_limits = ExecLimits {
        threads: 0,
        ..ExecLimits::default()
    };
    let err0 = run_recipe(
        &rc_recipe,
        Cursor::new(&fasta),
        &mut Vec::new(),
        &bad_limits,
    )
    .expect_err("threads=0 must be rejected");
    assert_eq!(err0.exit_code, moonwater_cli::EXIT_CONFIG);
}
