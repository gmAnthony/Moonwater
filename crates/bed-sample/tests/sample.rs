//! Conformance, determinism, uniformity, fail-closed, and config tests
//! for `moonwater.bed-sample` v0.1.0.

use std::collections::HashSet;
use std::io::BufReader;

use moonwater_bed_sample::{
    parse_config, sample_intervals, Config, Error, Limits, Order, SplitMix64, WhenFewer,
};
use moonwater_bedio::ErrorKind as BedIoErrorKind;

const PROBES_BED: &[u8] = b"\
# Synthetic BED5 probe calls (chrom, start, end, call, probe_id)
browser position chr1:1000-50000
track name=\"synthetic_probes\" description=\"Synthetic CNV probe calls\"

chr1\t1000\t1250\tNEUTRAL\tP001
chr1\t2400\t2650\tGAIN\tP002
chr1\t8100\t8350\tNEUTRAL\tP003
chr2\t1500\t1750\tLOSS\tP004
chr2\t6200\t6450\tNEUTRAL\tP005
chr7\t4100\t4350\tGAIN\tP006
chr7\t9800\t10050\tHOMDEL\tP007
chr17\t7572000\t7572250\tLOSS\tP008
chr17\t7579000\t7579250\tNEUTRAL\tP009
chrX\t12000\t12250\tGAIN\tP010
";

fn run_sample(input: &[u8], config: Config) -> Vec<u8> {
    let mut out = Vec::new();
    let r1 = sample_intervals(input, &mut out, &config, &Limits::default()).unwrap();
    let mut out_chunked = Vec::new();
    let r2 = sample_intervals(
        BufReader::with_capacity(1, input),
        &mut out_chunked,
        &config,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out, out_chunked, "1-byte BufReader diverged from slice");
    assert_eq!(r1, r2);
    out
}

#[test]
fn deterministic_exact_output_matches_independent_oracle_and_preserves_bed5() {
    let input_cfg = Config::with_options(4, 42, Order::Input, WhenFewer::KeepAll);
    let out_input = run_sample(PROBES_BED, input_cfg);
    assert_eq!(
        std::str::from_utf8(&out_input).unwrap(),
        "chr2\t6200\t6450\tNEUTRAL\tP005\n\
         chr7\t9800\t10050\tHOMDEL\tP007\n\
         chr17\t7572000\t7572250\tLOSS\tP008\n\
         chr17\t7579000\t7579250\tNEUTRAL\tP009\n"
    );
    // Repeated runs produce identical bytes.
    assert_eq!(out_input, run_sample(PROBES_BED, input_cfg));

    // Shuffled mode permutes the exact same sampled subset canonically.
    let shuffled_cfg = Config::with_options(4, 42, Order::Shuffled, WhenFewer::KeepAll);
    let out_shuffled = run_sample(PROBES_BED, shuffled_cfg);
    assert_eq!(
        std::str::from_utf8(&out_shuffled).unwrap(),
        "chr7\t9800\t10050\tHOMDEL\tP007\n\
         chr17\t7579000\t7579250\tNEUTRAL\tP009\n\
         chr17\t7572000\t7572250\tLOSS\tP008\n\
         chr2\t6200\t6450\tNEUTRAL\tP005\n"
    );
    assert_ne!(out_input, out_shuffled);

    let set_input: HashSet<&str> = std::str::from_utf8(&out_input).unwrap().lines().collect();
    let set_shuffled: HashSet<&str> = std::str::from_utf8(&out_shuffled)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(set_input, set_shuffled);
}

#[test]
fn seed_sensitivity_and_crlf_normalization() {
    let a = run_sample(PROBES_BED, Config::new(4, 42));
    let b = run_sample(PROBES_BED, Config::new(4, 43));
    let c = run_sample(PROBES_BED, Config::new(4, 0));
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_ne!(b, c);

    // CRLF input produces identical LF-terminated output as LF input.
    let crlf_probes: Vec<u8> = PROBES_BED
        .iter()
        .flat_map(|&byte| {
            if byte == b'\n' {
                vec![b'\r', b'\n']
            } else {
                vec![byte]
            }
        })
        .collect();
    assert_eq!(run_sample(&crlf_probes, Config::new(4, 42)), a);
}

#[test]
fn sample_size_zero_emits_empty_but_still_validates_all_records() {
    // Valid BED + sampleSize=0 -> 0 bytes, reads all 10 records.
    let mut out = Vec::new();
    let report = sample_intervals(
        PROBES_BED,
        &mut out,
        &Config::new(0, 42),
        &Limits::default(),
    )
    .unwrap();
    assert!(out.is_empty());
    assert_eq!(report.records_read, 10);
    assert_eq!(report.records_emitted, 0);

    // Empty BED + sampleSize=0 succeeds even under whenFewer=reject (0 < 0 is false).
    let mut out_empty = Vec::new();
    let report_empty = sample_intervals(
        b"# header only\ntrack name=empty\n".as_slice(),
        &mut out_empty,
        &Config::with_options(0, 42, Order::Input, WhenFewer::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert!(out_empty.is_empty());
    assert_eq!(report_empty.records_read, 0);
    assert_eq!(report_empty.records_emitted, 0);

    // Malformed BED MUST still be rejected even when sampleSize == 0!
    let mut out_bad = Vec::new();
    let err = sample_intervals(
        b"chr1\t100\t200\tOK\tP1\nchr1\t500\t400\tBAD\tP2\n".as_slice(),
        &mut out_bad,
        &Config::new(0, 42),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_bad.is_empty());
    assert!(matches!(
        err,
        Error::BedIo(ref e) if matches!(e.kind(), BedIoErrorKind::EmptyOrInvertedInterval { start: 500, end: 400 })
    ));

    // Compressed input MUST still be rejected even when sampleSize == 0!
    let err_gz = sample_intervals(
        &[0x1f, 0x8b, 0x08, 0x00][..],
        &mut out_bad,
        &Config::new(0, 42),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err_gz,
        Error::BedIo(ref e) if e.kind() == BedIoErrorKind::CompressedInput
    ));
}

#[test]
fn when_fewer_keep_all_versus_reject_and_large_sample_size_safety() {
    // keep_all returns all 10 probes in input order when sampleSize > N.
    let out_keep = run_sample(
        PROBES_BED,
        Config::with_options(20, 42, Order::Input, WhenFewer::KeepAll),
    );
    assert_eq!(out_keep.iter().filter(|&&b| b == b'\n').count(), 10);
    assert!(std::str::from_utf8(&out_keep)
        .unwrap()
        .starts_with("chr1\t1000\t1250\tNEUTRAL\tP001\n"));
    assert!(std::str::from_utf8(&out_keep)
        .unwrap()
        .ends_with("chrX\t12000\t12250\tGAIN\tP010\n"));

    // keep_all + shuffled with huge sampleSize (u64::MAX) does NOT OOM and shuffles all 10 rows.
    let out_full_shuffle = run_sample(
        PROBES_BED,
        Config::with_options(u64::MAX, 42, Order::Shuffled, WhenFewer::KeepAll),
    );
    assert_eq!(out_full_shuffle.iter().filter(|&&b| b == b'\n').count(), 10);
    assert_ne!(out_full_shuffle, out_keep);
    let set_keep: HashSet<&str> = std::str::from_utf8(&out_keep).unwrap().lines().collect();
    let set_shuf: HashSet<&str> = std::str::from_utf8(&out_full_shuffle)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(set_keep, set_shuf);

    // whenFewer = reject fails closed with InsufficientRecords and 0 stdout bytes.
    let mut out_rej = Vec::new();
    let err = sample_intervals(
        PROBES_BED,
        &mut out_rej,
        &Config::with_options(20, 42, Order::Input, WhenFewer::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_rej.is_empty());
    assert!(matches!(
        err,
        Error::InsufficientRecords {
            requested: 20,
            available: 10
        }
    ));
    let msg = err.to_string();
    assert!(msg.contains("20") && msg.contains("10"));
    // PHI-safe diagnostic never leaks probe names or chromosomes.
    assert!(!msg.contains("P001") && !msg.contains("chr1"));

    // Exact match N == sampleSize succeeds under whenFewer = reject.
    let mut out_exact = Vec::new();
    let rep = sample_intervals(
        PROBES_BED,
        &mut out_exact,
        &Config::with_options(10, 42, Order::Input, WhenFewer::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(rep.records_read, 10);
    assert_eq!(rep.records_emitted, 10);
    assert_eq!(out_exact, out_keep);
}

#[test]
fn statistical_uniformity_sanity_check_across_independent_seeds() {
    // 10 items, sampleSize = 3, 5_000 independent seeds -> expected inclusion = 1_500 per item.
    // Standard error = sqrt(5000 * 0.3 * 0.7) ≈ 32.4; 5-sigma window is [1338, 1662].
    let mut input = Vec::new();
    for i in 0..10u64 {
        let line = format!("chr1\t{}\t{}\tID_{i}\n", i * 10, i * 10 + 5);
        input.extend_from_slice(line.as_bytes());
    }

    let trials = 5_000u64;
    let mut item_counts = [0u64; 10];
    let mut first_slot_counts = [0u64; 10];
    let mut out = Vec::new();

    for seed in 0..trials {
        out.clear();
        let cfg = Config::with_options(3, seed, Order::Shuffled, WhenFewer::Reject);
        let rep = sample_intervals(input.as_slice(), &mut out, &cfg, &Limits::default()).unwrap();
        assert_eq!(rep.records_emitted, 3);

        let text = std::str::from_utf8(&out).unwrap();
        let mut seen = [false; 10];
        for (pos, line) in text.lines().enumerate() {
            let idx: usize = line.rsplit("ID_").next().unwrap().parse().unwrap();
            assert!(!seen[idx], "duplicate record sampled without replacement");
            seen[idx] = true;
            item_counts[idx] += 1;
            if pos == 0 {
                first_slot_counts[idx] += 1;
            }
        }
    }

    for (idx, &count) in item_counts.iter().enumerate() {
        assert!(
            (1_300..=1_700).contains(&count),
            "item {idx} inclusion count {count} outside expected [1300, 1700] around 1500"
        );
    }
    // First output slot under shuffled mode has expected count 5000 / 10 = 500 (SE ≈ 21.2).
    for (idx, &count) in first_slot_counts.iter().enumerate() {
        assert!(
            (380..=620).contains(&count),
            "item {idx} first-slot count {count} outside expected [380, 620] around 500"
        );
    }
}

#[test]
fn splitmix64_and_lemire_bounded_edge_cases() {
    let mut rng = SplitMix64::new(42);
    // Exact SplitMix64 reference sequence for seed=42 (matching moonwater.redact).
    assert_eq!(rng.next_u64(), 0xBDD7_3226_2FEB_6E95);
    assert_eq!(rng.next_u64(), 0x28EF_E333_B266_F103);

    let mut r = SplitMix64::new(12345);
    assert_eq!(r.next_bounded(1), 0);
    for bound in [2u64, 3, 7, 16, 100, 1_000_003, u64::MAX] {
        let v = r.next_bounded(bound);
        assert!(v < bound);
    }
}

#[test]
fn limits_and_config_parsing_reject_invalid_inputs() {
    // Execution limits fail closed with is_limit() == true and 0 output bytes.
    let mut out = Vec::new();
    let err_rec = sample_intervals(
        PROBES_BED,
        &mut out,
        &Config::new(2, 42),
        &Limits::new(1024, 5),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(err_rec.is_limit());

    let err_line = sample_intervals(
        PROBES_BED,
        &mut out,
        &Config::new(2, 42),
        &Limits::new(8, 100),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(err_line.is_limit());

    // Valid JSON configs
    assert_eq!(
        parse_config(br#"{"sampleSize":5,"seed":42}"#).unwrap(),
        Config::with_options(5, 42, Order::Input, WhenFewer::KeepAll)
    );
    assert_eq!(
        parse_config(
            br#"{"sampleSize":0,"seed":18446744073709551615,"order":"shuffled","whenFewer":"reject"}"#
        )
        .unwrap(),
        Config::with_options(0, u64::MAX, Order::Shuffled, WhenFewer::Reject)
    );

    // Invalid JSON configs (all must return Error::InvalidConfig)
    for bad in [
        b"{}".as_slice(),
        br#"{"sampleSize":5}"#,
        br#"{"seed":42}"#,
        br#"{"sampleSize":-1,"seed":42}"#,
        br#"{"sampleSize":5,"seed":-1}"#,
        br#"{"sampleSize":5.5,"seed":42}"#,
        br#"{"sampleSize":05,"seed":42}"#,
        br#"{"sampleSize":18446744073709551616,"seed":42}"#,
        br#"{"sampleSize":5,"seed":42,"order":"random"}"#,
        br#"{"sampleSize":5,"seed":42,"whenFewer":"ignore"}"#,
        br#"{"sampleSize":5,"seed":42,"sampleSize":6}"#,
        br#"{"sampleSize":5,"seed":42,"unknown":true}"#,
        br#"{"sampleSize":5,"seed":42} trailing"#,
        b"[]",
        &[0xff, 0xfe],
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {:?}",
            String::from_utf8_lossy(bad)
        );
    }
}
