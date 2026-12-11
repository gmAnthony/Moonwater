//! Conformance, Decision 1A termination, overflow safety, fail-closed limits,
//! and strict config tests for `moonwater.bed-windows` v0.1.0.

use std::io::BufReader;

use moonwater_bed_windows::{generate_windows, parse_config, Config, Error, Limits};
use moonwater_bedio::GenomeErrorKind;

const GENOME_FIXTURE: &[u8] = b"\
# Synthetic reference genome mixing 2-col .chrom.sizes and 5-col .fa.fai
chr1\t100
chr2\t75\t101\t60\t61
chr3\t30
";

fn run_windows(input: &[u8], config: Config) -> Vec<u8> {
    let mut out = Vec::new();
    let r1 = generate_windows(input, &mut out, &config, &Limits::default()).unwrap();
    let mut out_chunked = Vec::new();
    let r2 = generate_windows(
        BufReader::with_capacity(1, input),
        &mut out_chunked,
        &config,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out, out_chunked, "1-byte BufReader diverged from slice");
    assert_eq!(r1, r2);
    assert_eq!(r1.bytes_written as usize, out.len());
    out
}

#[test]
fn contiguous_tiling_matches_fixture_and_preserves_genome_order() {
    let out = run_windows(GENOME_FIXTURE, Config::new(50));
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t0\t50\n\
         chr1\t50\t100\n\
         chr2\t0\t50\n\
         chr2\t50\t75\n\
         chr3\t0\t30\n"
    );

    // Non-lexicographic genome order must be preserved verbatim.
    let reversed = b"chr10\t20\nchr2\t20\nchr1\t20\n";
    let out_rev = run_windows(reversed, Config::new(15));
    assert_eq!(
        std::str::from_utf8(&out_rev).unwrap(),
        "chr10\t0\t15\nchr10\t15\t20\nchr2\t0\t15\nchr2\t15\t20\nchr1\t0\t15\nchr1\t15\t20\n"
    );
}

#[test]
fn sliding_windows_enforce_approved_decision_1a_termination() {
    // L=100, w=50, s=25 -> [0,50), [25,75), [50,100) and STOP (no [75,100)).
    // L=75,  w=50, s=25 -> [0,50), [25,75) and STOP (no [50,75)).
    // L=30,  w=50, s=25 -> [0,30) and STOP (no [25,30)).
    let cfg = Config::with_options(50, 25, 1, false);
    let out = run_windows(GENOME_FIXTURE, cfg);
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t0\t50\n\
         chr1\t25\t75\n\
         chr1\t50\t100\n\
         chr2\t0\t50\n\
         chr2\t25\t75\n\
         chr3\t0\t30\n"
    );

    // Non-divisible contig length with stepSize < windowSize:
    // L=100, w=40, s=15 -> [0,40), [15,55), [30,70), [45,85), [60,100) and STOP.
    let out2 = run_windows(b"chr1\t100\n", Config::with_options(40, 15, 1, false));
    assert_eq!(
        std::str::from_utf8(&out2).unwrap(),
        "chr1\t0\t40\nchr1\t15\t55\nchr1\t30\t70\nchr1\t45\t85\nchr1\t60\t100\n"
    );

    // Non-exact clamp at contig end:
    // L=90, w=40, s=15 -> [0,40), [15,55), [30,70), [45,85), [60,90) and STOP (no [75,90)).
    let out3 = run_windows(b"chr1\t90\n", Config::with_options(40, 15, 1, false));
    assert_eq!(
        std::str::from_utf8(&out3).unwrap(),
        "chr1\t0\t40\nchr1\t15\t55\nchr1\t30\t70\nchr1\t45\t85\nchr1\t60\t90\n"
    );
}

#[test]
fn gapped_windows_step_greater_than_window() {
    // L=100, w=30, s=40 -> [0,30), [40,70), [80,100)
    // L=75,  w=30, s=40 -> [0,30), [40,70) (next pos 80 >= 75, terminates)
    // L=30,  w=30, s=40 -> [0,30)
    let out = run_windows(GENOME_FIXTURE, Config::with_options(30, 40, 1, false));
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t0\t30\n\
         chr1\t40\t70\n\
         chr1\t80\t100\n\
         chr2\t0\t30\n\
         chr2\t40\t70\n\
         chr3\t0\t30\n"
    );
}

#[test]
fn min_window_size_drops_short_tails_and_short_contigs() {
    let out = run_windows(GENOME_FIXTURE, Config::with_options(50, 50, 40, false));
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t0\t50\n\
         chr1\t50\t100\n\
         chr2\t0\t50\n"
    );

    // Every contig shorter than minWindowSize -> 0 output bytes, exit success.
    let mut empty_out = Vec::new();
    let report = generate_windows(
        &b"chr1\t10\nchr2\t19\n"[..],
        &mut empty_out,
        &Config::with_options(50, 50, 20, true),
        &Limits::default(),
    )
    .unwrap();
    assert!(empty_out.is_empty());
    assert_eq!(report.genome_chroms, 2);
    assert_eq!(report.windows_emitted, 0);
    assert_eq!(report.bytes_written, 0);
}

#[test]
fn emit_name_produces_bed4_with_one_based_per_contig_index() {
    let out = run_windows(GENOME_FIXTURE, Config::with_options(50, 50, 1, true));
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t0\t50\tchr1_1\n\
         chr1\t50\t100\tchr1_2\n\
         chr2\t0\t50\tchr2_1\n\
         chr2\t50\t75\tchr2_2\n\
         chr3\t0\t30\tchr3_1\n"
    );

    // Combined with minWindowSize dropping a contig completely does not affect other contigs' 1-based idx.
    let out_filtered = run_windows(GENOME_FIXTURE, Config::with_options(50, 50, 40, true));
    assert_eq!(
        std::str::from_utf8(&out_filtered).unwrap(),
        "chr1\t0\t50\tchr1_1\n\
         chr1\t50\t100\tchr1_2\n\
         chr2\t0\t50\tchr2_1\n"
    );
}

#[test]
fn crlf_and_comment_and_blank_lines_are_handled_identically() {
    let crlf = b"# header\r\n\r\nchr1\t60\r\n# mid comment\r\nchr2\t30\t61\t60\t61\r\n";
    let out = run_windows(crlf, Config::new(50));
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t0\t50\nchr1\t50\t60\nchr2\t0\t30\n"
    );
}

#[test]
fn u64_max_coordinates_and_steps_never_overflow() {
    let huge_genome = format!("chrMax\t{}\n", u64::MAX);

    // 1. windowSize == u64::MAX
    let out1 = run_windows(huge_genome.as_bytes(), Config::new(u64::MAX));
    assert_eq!(
        std::str::from_utf8(&out1).unwrap(),
        format!("chrMax\t0\t{}\n", u64::MAX)
    );

    // 2. stepSize == u64::MAX with small windowSize
    let out2 = run_windows(
        huge_genome.as_bytes(),
        Config::with_options(100, u64::MAX, 1, false),
    );
    assert_eq!(std::str::from_utf8(&out2).unwrap(), "chrMax\t0\t100\n");

    // 3. pos + stepSize overflows u64 after 2nd window
    let out3 = run_windows(
        huge_genome.as_bytes(),
        Config::with_options(10, u64::MAX - 20, 1, true),
    );
    assert_eq!(
        std::str::from_utf8(&out3).unwrap(),
        format!(
            "chrMax\t0\t10\tchrMax_1\nchrMax\t{}\t{}\tchrMax_2\n",
            u64::MAX - 20,
            u64::MAX - 10
        )
    );

    // 4. pos + windowSize saturates at u64::MAX and clamps cleanly
    let out4 = run_windows(
        huge_genome.as_bytes(),
        Config::with_options(10, u64::MAX - 5, 1, false),
    );
    assert_eq!(
        std::str::from_utf8(&out4).unwrap(),
        format!("chrMax\t0\t10\nchrMax\t{}\t{}\n", u64::MAX - 5, u64::MAX)
    );
}

#[test]
fn malformed_empty_duplicate_zero_length_and_compressed_genomes_fail_closed() {
    let cfg = Config::new(50);

    // Empty / comment-only genome -> EmptyGenome
    let mut out = Vec::new();
    let err = generate_windows(
        &b"# comment only\n\n"[..],
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(err, Error::Genome(ref g) if g.kind() == GenomeErrorKind::EmptyGenome));
    assert_eq!(err.kind_name(), "empty_genome");

    // Zero-length contig -> InvalidSize
    let mut out = Vec::new();
    let err = generate_windows(
        &b"chr1\t100\nchr2\t0\n"[..],
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(err, Error::Genome(ref g) if g.kind() == GenomeErrorKind::InvalidSize));
    assert_eq!(err.kind_name(), "invalid_chrom_size");
    assert_eq!(err.line(), Some(2));
    assert_eq!(err.record_index(), Some(1));

    // Duplicate contig -> DuplicateChrom
    let mut out = Vec::new();
    let err = generate_windows(
        &b"chr1\t100\nchr1\t200\n"[..],
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(err, Error::Genome(ref g) if g.kind() == GenomeErrorKind::DuplicateChrom));
    assert_eq!(err.kind_name(), "duplicate_chrom");

    // Compressed gzip input -> CompressedInput
    let mut out = Vec::new();
    let err = generate_windows(
        &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00][..],
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(err, Error::Genome(ref g) if g.kind() == GenomeErrorKind::CompressedInput));
    assert_eq!(err.kind_name(), "compressed_input");

    // Too few fields
    let mut out = Vec::new();
    let err = generate_windows(&b"chr1\n"[..], &mut out, &cfg, &Limits::default()).unwrap_err();
    assert!(out.is_empty());
    assert_eq!(err.kind_name(), "too_few_fields");
}

#[test]
fn enforces_max_input_bytes_and_max_output_bytes_with_zero_output_on_error() {
    let input = b"chr1\t100\nchr2\t50\n"; // 17 bytes
    let cfg = Config::new(50);

    // Exact boundary for max_input_bytes succeeds (both slice and 1-byte reader).
    let exact_in = Limits::new(1024, 100, input.len(), 1024);
    let mut out = Vec::new();
    generate_windows(
        BufReader::with_capacity(1, &input[..]),
        &mut out,
        &cfg,
        &exact_in,
    )
    .unwrap();
    assert_eq!(out, b"chr1\t0\t50\nchr1\t50\t100\nchr2\t0\t50\n");

    // 1 byte below input length fails with InputTooLarge and 0 output bytes.
    let small_in = Limits::new(1024, 100, input.len() - 1, 1024);
    let mut err_out = Vec::new();
    let err = generate_windows(
        BufReader::with_capacity(1, &input[..]),
        &mut err_out,
        &cfg,
        &small_in,
    )
    .unwrap_err();
    assert!(err_out.is_empty());
    assert!(err.is_limit());
    assert_eq!(err.kind_name(), "input_too_large");

    // Exact boundary for max_output_bytes succeeds.
    let exact_out_len = out.len();
    let exact_out_limits = Limits::new(1024, 100, 1024, exact_out_len);
    let mut out2 = Vec::new();
    generate_windows(&input[..], &mut out2, &cfg, &exact_out_limits).unwrap();
    assert_eq!(out2, out);

    // 1 byte below output length fails with OutputTooLarge and 0 bytes written!
    let small_out_limits = Limits::new(1024, 100, 1024, exact_out_len - 1);
    let mut err_out2 = Vec::new();
    let err = generate_windows(&input[..], &mut err_out2, &cfg, &small_out_limits).unwrap_err();
    assert!(err_out2.is_empty());
    assert!(err.is_limit());
    assert_eq!(err.kind_name(), "output_too_large");

    // Adversarial huge contig rejected immediately via O(G) pre-check with 0 output bytes.
    let mut err_out3 = Vec::new();
    let err = generate_windows(
        &b"chr1\t1000000000000000\n"[..],
        &mut err_out3,
        &Config::new(1),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(err_out3.is_empty());
    assert!(err.is_limit());
    assert_eq!(err.kind_name(), "output_too_large");
}

#[test]
fn strict_config_json_parser_accepts_defaults_and_rejects_invalid_configs() {
    // Minimal config: only required windowSize
    let minimal = parse_config(br#"{"windowSize":100}"#).unwrap();
    assert_eq!(minimal, Config::with_options(100, 100, 1, false));

    // Full config with whitespace and all optional keys
    let full = parse_config(
        br#"{ "windowSize" : 50 , "stepSize" : 25 , "minWindowSize" : 20 , "emitName" : true }"#,
    )
    .unwrap();
    assert_eq!(full, Config::with_options(50, 25, 20, true));

    // Boundary: minWindowSize == windowSize is valid
    let eq = parse_config(br#"{"windowSize":50,"minWindowSize":50}"#).unwrap();
    assert_eq!(eq, Config::with_options(50, 50, 50, false));

    // All invalid configs fail closed with Error::InvalidConfig
    let invalid_cases: &[&[u8]] = &[
        b"{}",                                               // missing windowSize
        br#"{"windowSize":0}"#,                              // windowSize == 0
        br#"{"windowSize":50,"stepSize":0}"#,                // stepSize == 0
        br#"{"windowSize":50,"minWindowSize":0}"#,           // minWindowSize == 0
        br#"{"windowSize":50,"minWindowSize":51}"#,          // minWindowSize > windowSize
        br#"{"windowSize":-5}"#,                             // negative
        br#"{"windowSize":50.5}"#,                           // float
        br#"{"windowSize":050}"#,                            // leading zero
        br#"{"windowSize":99999999999999999999999}"#,        // u64 overflow
        br#"{"windowSize":"50"}"#,                           // string instead of int
        br#"{"windowSize":50,"emitName":"true"}"#,           // string instead of bool
        br#"{"windowSize":50,"emitName":1}"#,                // int instead of bool
        br#"{"windowSize":50,"unknownKey":1}"#,              // unknown key
        br#"{"windowSize":50,"windowSize":50}"#,             // duplicate key
        br#"{"windowSize":50,"stepSize":10,"stepSize":10}"#, // duplicate optional key
        br#"{"windowSize":50} trailing"#,                    // trailing bytes
        b"[]",                                               // non-object
        &[0xff, 0xfe],                                       // invalid UTF-8
    ];
    for raw in invalid_cases {
        let err = parse_config(raw).unwrap_err();
        assert!(
            err.is_config(),
            "expected InvalidConfig for {:?}, got {err:?}",
            String::from_utf8_lossy(raw)
        );
    }

    // Programmatic invalid Config also fails closed with 0 bytes written.
    let mut out = Vec::new();
    let err = generate_windows(
        GENOME_FIXTURE,
        &mut out,
        &Config::with_options(10, 10, 11, false),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(err.is_config());
}
