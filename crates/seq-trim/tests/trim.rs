//! Conformance, edge-case, and ADR-0006 multi-thread equivalence tests for
//! `moonwater.seq-trim` v0.1.0.

use std::io::{BufReader, Cursor};

use moonwater_seq_trim::{
    parse_config, trim_read_bounds, trim_reads, Config, Error, Limits, QualityTrimMode, TrimReport,
};

#[test]
fn matches_mott_adapter_golden_fixture_exactly() {
    let input = include_bytes!("../fixtures/reads-mott-adapter.fq");
    let expected = include_bytes!("../fixtures/expected-mott-adapter.fq");
    let config = parse_config(
        br#"{
            "adapter3Prime": "AGATCGGAAG",
            "adapterMinOverlap": 5,
            "minLength": 6,
            "phredOffset": 33,
            "qualityThreshold": 20,
            "qualityTrimMode": "mott",
            "trim5PrimeQuality": false,
            "trimLeft": 0,
            "trimRight": 0
        }"#,
    )
    .unwrap();

    let mut out = Vec::new();
    let report = trim_reads(&input[..], &mut out, &config, &Limits::default()).unwrap();
    assert_eq!(out, expected);
    assert_eq!(
        report,
        TrimReport {
            records_read: 5,
            records_kept: 4,
            records_dropped: 1,
            bases_read: 72,
            bases_kept: 36,
        }
    );
}

#[test]
fn matches_tail_crop_golden_fixture_exactly() {
    let input = include_bytes!("../fixtures/reads-tail-crop.fq");
    let expected = include_bytes!("../fixtures/expected-tail-crop.fq");
    let config = parse_config(
        br#"{
            "adapter3Prime": null,
            "adapterMinOverlap": 5,
            "minLength": 4,
            "phredOffset": 33,
            "qualityThreshold": 20,
            "qualityTrimMode": "tail_threshold",
            "trim5PrimeQuality": true,
            "trimLeft": 2,
            "trimRight": 1
        }"#,
    )
    .unwrap();

    let mut out = Vec::new();
    let report = trim_reads(&input[..], &mut out, &config, &Limits::default()).unwrap();
    assert_eq!(out, expected);
    assert_eq!(
        report,
        TrimReport {
            records_read: 3,
            records_kept: 2,
            records_dropped: 1,
            bases_read: 23,
            bases_kept: 10,
        }
    );
}

#[test]
fn rejects_invalid_phred64_fixture_fail_closed() {
    let input = include_bytes!("../fixtures/invalid-phred64.fq");
    let config = Config {
        phred_offset: 64,
        ..Config::default()
    };
    let mut out = Vec::new();
    let err = trim_reads(&input[..], &mut out, &config, &Limits::default()).unwrap_err();
    match err {
        Error::InvalidQualityScore {
            phred_offset: 64,
            byte: b'!',
            record: 1,
            position: 1,
        } => {}
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn validates_full_read_phred_even_inside_cropped_or_trimmed_regions() {
    // Byte 0 is '!' (ASCII 33 < 64) even though trimLeft=2 would crop it away.
    let input = b"@r1\nACGTACGT\n+\n!@hhhhhh\n";
    let config = Config {
        phred_offset: 64,
        trim_left: 2,
        trim_right: 2,
        min_length: 0,
        ..Config::default()
    };
    let mut out = Vec::new();
    let err = trim_reads(&input[..], &mut out, &config, &Limits::default()).unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidQualityScore {
            phred_offset: 64,
            byte: b'!',
            record: 0,
            position: 0
        }
    ));

    // Direct call to trim_read_bounds also rejects > 126 (0x7F).
    let err_hi = trim_read_bounds(b"AC", &[b'I', 127], &Config::default(), 7).unwrap_err();
    assert!(matches!(
        err_hi,
        Error::InvalidQualityScore {
            phred_offset: 33,
            byte: 127,
            record: 7,
            position: 1
        }
    ));
}

#[test]
fn fixed_crop_and_min_length_zero_behavior() {
    let input = b"@r1\nACGT\n+\nIIII\n@r2\nAC\n+\nII\n";
    let config = Config {
        phred_offset: 33,
        trim_left: 2,
        trim_right: 2,
        min_length: 0,
        ..Config::default()
    };
    let mut out = Vec::new();
    let report = trim_reads(&input[..], &mut out, &config, &Limits::default()).unwrap();
    assert_eq!(out, b"@r1\n\n+\n\n@r2\n\n+\n\n");
    assert_eq!(report.records_kept, 2);
    assert_eq!(report.bases_kept, 0);
}

#[test]
fn exact_adapter_leftmost_full_and_longest_partial_overlap_and_case_preservation() {
    // Leftmost full match beats a second later occurrence; lowercase adapter matches mixed-case read.
    let cfg = Config {
        phred_offset: 33,
        adapter_3_prime: Some("atatat".to_string()),
        adapter_min_overlap: 2,
        min_length: 0,
        ..Config::default()
    };
    // Full match at index 2 (not index 8)
    assert_eq!(
        trim_read_bounds(b"gCATATATccATATAT", b"IIIIIIIIIIIIIIII", &cfg, 0).unwrap(),
        Some((0, 2))
    );
    // Partial suffix overlap: read ends in "ATAT" (ov=4) AND "AT" (ov=2); longest (4) MUST win!
    assert_eq!(
        trim_read_bounds(b"ggccAtAt", b"IIIIIIII", &cfg, 0).unwrap(),
        Some((0, 4))
    );
    // Overlap of length 1 < adapter_min_overlap=2 -> no cut!
    assert_eq!(
        trim_read_bounds(b"ggccA", b"IIIII", &cfg, 0).unwrap(),
        Some((0, 5))
    );
    // Full match at index 0 leaves empty read (kept when minLength == 0).
    assert_eq!(
        trim_read_bounds(b"ATATATgg", b"IIIIIIII", &cfg, 0).unwrap(),
        Some((0, 0))
    );

    // RNA adapter with U and N, plus adapterMinOverlap > adapter.len():
    // full exact match still trims, partial does not.
    let cfg_short = Config {
        phred_offset: 33,
        adapter_3_prime: Some("ACUN".to_string()),
        adapter_min_overlap: 5,
        min_length: 1,
        ..Config::default()
    };
    assert_eq!(
        trim_read_bounds(b"ggacunTT", b"IIIIIIII", &cfg_short, 0).unwrap(),
        Some((0, 2))
    );
    assert_eq!(
        trim_read_bounds(b"ggACU", b"IIIII", &cfg_short, 0).unwrap(),
        Some((0, 5))
    );
}

#[test]
fn mott_tie_breaking_and_phred64_exactness() {
    // Phred+33, T=20 ('5' = 53 = Q20, '+' = 43 = Q10, '?' = 63 = Q30, 'I' = 73 = Q40)
    let cfg33 = Config {
        phred_offset: 33,
        quality_trim_mode: QualityTrimMode::Mott,
        quality_threshold: 20,
        min_length: 0,
        ..Config::default()
    };
    // Q = [20, 10] -> idx 1: +10 (cut=1), idx 0: +10 (tie -> NOT > 10 -> cut stays 1, keeps Q=20!)
    assert_eq!(
        trim_read_bounds(b"AC", b"5+", &cfg33, 0).unwrap(),
        Some((0, 1))
    );
    // Q = [10, 20, 10] -> idx 2: +10 (cut=2), idx 1: +10, idx 0: +20 (cut=0) -> trimmed to 0 bp
    assert_eq!(
        trim_read_bounds(b"ACG", b"+5+", &cfg33, 0).unwrap(),
        Some((0, 0))
    );
    // Q = [30, 30, 10, 10, 25] -> full right-to-left global argmax trims past Q25 tip to len 2
    assert_eq!(
        trim_read_bounds(b"ACGTA", b"??++:", &cfg33, 0).unwrap(),
        Some((0, 2))
    );
    // All Q >= 20 -> unchanged
    assert_eq!(
        trim_read_bounds(b"ACGT", b"?5I5", &cfg33, 0).unwrap(),
        Some((0, 4))
    );

    // Phred+64: '@' = Q0, 'T' (84) = Q20, 'h' (104) = Q40
    let cfg64 = Config {
        phred_offset: 64,
        quality_trim_mode: QualityTrimMode::Mott,
        quality_threshold: 20,
        min_length: 1,
        ..Config::default()
    };
    // Qual "hhhT@@h" -> Q = [40, 40, 40, 20, 0, 0, 40] -> tip h (-20), @@ (0, +20 at idx 4), T (+20 tie -> keep idx 4!)
    assert_eq!(
        trim_read_bounds(b"ACGTACG", b"hhhT@@h", &cfg64, 0).unwrap(),
        Some((0, 4))
    );
}

#[test]
fn stage_order_crop_then_adapter_then_quality_then_min_length() {
    // Read: "XX" (crop left 2) + "ACGT" (Q=40) + "tt" (Q=2) + "AGATC" (5-bp partial adapter, Q=40) + "Y" (crop right 1)
    // Stage 2 crops "XX" and "Y" -> "ACGTttAGATC" (qual "IIII##IIIII")
    // Stage 3 removes 3' partial adapter "AGATC" -> "ACGTtt" (qual "IIII##")
    // Stage 4 tail_threshold Q20 removes "tt" -> "ACGT" (qual "IIII")
    // Stage 5 minLength=4 keeps "ACGT".
    // (If adapter had run before cropRight=1, "AGATCY" would NOT have ended in "AGATC"!)
    let input = b"@ordered\nXXACGTttAGATCY\n+\nIIIIII##IIIIII\n";
    let config = Config {
        phred_offset: 33,
        trim_left: 2,
        trim_right: 1,
        adapter_3_prime: Some("AGATCGGAAG".to_string()),
        adapter_min_overlap: 5,
        quality_trim_mode: QualityTrimMode::TailThreshold,
        quality_threshold: 20,
        trim_5_prime_quality: false,
        min_length: 4,
    };
    let mut out = Vec::new();
    let report = trim_reads(&input[..], &mut out, &config, &Limits::default()).unwrap();
    assert_eq!(out, b"@ordered\nACGT\n+\nIIII\n");
    assert_eq!(report.records_kept, 1);
}

#[test]
fn parse_config_accepts_minimal_and_rejects_invalid_configs() {
    let minimal = parse_config(br#"{"phredOffset":33}"#).unwrap();
    assert_eq!(minimal, Config::default());

    let phred64 = parse_config(br#"{"phredOffset":64,"adapter3Prime":null}"#).unwrap();
    assert_eq!(phred64.phred_offset, 64);
    assert_eq!(phred64.adapter_3_prime, None);

    let invalid_cases: &[&[u8]] = &[
        b"{}",
        br#"{"qualityTrimMode":"mott"}"#,
        br#"{"phredOffset":32}"#,
        br#"{"phredOffset":65}"#,
        br#"{"phredOffset":33,"adapter3Prime":""}"#,
        br#"{"phredOffset":33,"adapter3Prime":"ACGTX"}"#,
        br#"{"phredOffset":33,"adapterMinOverlap":0}"#,
        br#"{"phredOffset":33,"adapterMinOverlap":257}"#,
        br#"{"phredOffset":33,"qualityTrimMode":"bwa"}"#,
        br#"{"phredOffset":33,"qualityThreshold":94}"#,
        br#"{"phredOffset":33,"qualityTrimMode":"none","trim5PrimeQuality":true}"#,
        br#"{"phredOffset":33,"qualityTrimMode":"mott","trim5PrimeQuality":true}"#,
        br#"{"phredOffset":33,"phredOffset":33}"#,
        br#"{"phredOffset":33,"unknown":1}"#,
        br#"{"phredOffset":33,"qualityThreshold":20.0}"#,
        br#"{"phredOffset":33,"trimLeft":-1}"#,
        br#"{"phredOffset":33} trailing"#,
    ];
    for raw in invalid_cases {
        assert!(
            parse_config(raw).is_err(),
            "expected config rejection for {}",
            String::from_utf8_lossy(raw)
        );
    }

    // threads == 0 rejected
    let zero_threads = Limits::default().with_threads(0);
    let mut out = Vec::new();
    let err = trim_reads(&b""[..], &mut out, &Config::default(), &zero_threads).unwrap_err();
    assert!(matches!(err, Error::InvalidConfig(_)));
}

#[test]
fn chunk_and_crlf_invariance() {
    let crlf_input = b"@r1\r\nACGTACGTAGATCGGAAGTT\r\n+r1\r\nIIIIIIIIIIIIIIIIIIII\r\n@r2\r\nGGGCCCAAATTT\r\n+\r\nIIIIII!!!!!I\r\n";
    let config = Config {
        phred_offset: 33,
        adapter_3_prime: Some("AGATCGGAAG".to_string()),
        quality_trim_mode: QualityTrimMode::Mott,
        quality_threshold: 20,
        min_length: 6,
        ..Config::default()
    };

    let mut normal_out = Vec::new();
    let normal_report = trim_reads(
        &crlf_input[..],
        &mut normal_out,
        &config,
        &Limits::default(),
    )
    .unwrap();

    // 1-byte BufReader chunk boundary stress test
    let tiny_reader = BufReader::with_capacity(1, Cursor::new(&crlf_input[..]));
    let mut chunked_out = Vec::new();
    let chunked_report =
        trim_reads(tiny_reader, &mut chunked_out, &config, &Limits::default()).unwrap();

    assert_eq!(normal_out, chunked_out);
    assert_eq!(normal_report, chunked_report);
    assert_eq!(
        normal_out,
        b"@r1\nACGTACGT\n+\nIIIIIIII\n@r2\nGGGCCC\n+\nIIIIII\n"
    );
}

#[test]
fn enforces_max_records_limit_consistently_across_threads() {
    let mut input = Vec::new();
    for i in 0..10 {
        input.extend_from_slice(format!("@r{i}\nACGTACGT\n+\nIIIIIIII\n").as_bytes());
    }
    let config = Config::default();

    // Empty input succeeds even with max_records = 0.
    for threads in [1usize, 2, 4] {
        let mut out = Vec::new();
        let rep = trim_reads(
            &b""[..],
            &mut out,
            &config,
            &Limits::new(1024 * 1024, 0).with_threads(threads),
        )
        .unwrap();
        assert_eq!(rep, TrimReport::default());
        assert!(out.is_empty());
    }

    // Exact boundary: 10 records with max_records = 10 succeeds.
    for threads in [1usize, 2, 4] {
        let mut out = Vec::new();
        let rep = trim_reads(
            &input[..],
            &mut out,
            &config,
            &Limits::new(1024 * 1024, 10).with_threads(threads),
        )
        .unwrap();
        assert_eq!(rep.records_read, 10);
        assert_eq!(rep.records_kept, 10);
    }

    // 10 records with max_records = 9 fails with TooManyRecords (is_limit == true).
    for threads in [1usize, 2, 4] {
        let mut out = Vec::new();
        let err = trim_reads(
            &input[..],
            &mut out,
            &config,
            &Limits::new(1024 * 1024, 9).with_threads(threads),
        )
        .unwrap_err();
        assert!(err.is_limit());
        assert!(matches!(err, Error::TooManyRecords { limit: 9 }));
    }
}

fn synthetic_fastq_batch(record_count: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(record_count * 120);
    let patterns: &[(&str, &str)] = &[
        (
            "ACGTACGTACGTAGATCGGAAGAGCACACGT",
            "IIIIIIIIIIIIIIIIIIIIIIIIIIIIIII",
        ),
        ("ttggccaaTTGGCCAAaa##AGATC", "IIIIIIIIIIIIIIII!!##IIIII"),
        ("GGGCCCAAATTTGGGCCCAAATTT", "IIIIIIIIIIII!!!!!!!I5555"),
        ("ACGTAGATC", "IIIIIIIII"),
        (
            "NNNNACGTACGTACGTACGTACGTACGTAGAT",
            "####IIIIIIIIIIIIIIIIIIIIIIIIII55",
        ),
    ];
    for i in 0..record_count {
        let (seq, qual) = patterns[i % patterns.len()];
        // Ensure seq has only valid graphic ASCII (replace any '#' in seq pattern safely)
        let clean_seq = seq.replace('#', "N");
        data.extend_from_slice(format!("@read_{i} lane=1\n{clean_seq}\n+\n{qual}\n").as_bytes());
    }
    data
}

#[test]
fn multi_thread_bit_for_bit_equivalence_1t_2t_4t_8t() {
    // Native: 12,000 records (~1.0 MB) spans multiple 256 KiB parallel batches.
    // wasm32: single-threaded runtime; keep input compact for debug WASI memory budget.
    #[cfg(not(target_arch = "wasm32"))]
    let record_count = 12_000;
    #[cfg(target_arch = "wasm32")]
    let record_count = 150;

    let input = synthetic_fastq_batch(record_count);
    let config = Config {
        phred_offset: 33,
        trim_left: 1,
        trim_right: 0,
        adapter_3_prime: Some("AGATCGGAAG".to_string()),
        adapter_min_overlap: 5,
        quality_trim_mode: QualityTrimMode::Mott,
        quality_threshold: 20,
        trim_5_prime_quality: false,
        min_length: 8,
    };

    let mut baseline_out = Vec::new();
    let baseline_report = trim_reads(
        &input[..],
        &mut baseline_out,
        &config,
        &Limits::default().with_threads(1),
    )
    .unwrap();
    assert_eq!(baseline_report.records_read, record_count as u64);
    assert!(baseline_report.records_kept > 0);
    assert!(baseline_report.records_dropped > 0);

    for threads in [2usize, 4, 8] {
        let mut out = Vec::new();
        let report = trim_reads(
            &input[..],
            &mut out,
            &config,
            &Limits::default().with_threads(threads),
        )
        .unwrap();
        assert_eq!(
            report, baseline_report,
            "TrimReport diverged at threads={threads}"
        );
        assert_eq!(
            out, baseline_out,
            "trimmed FASTQ bytes diverged at threads={threads}"
        );
    }
}

#[test]
fn multi_thread_error_precedence_matches_single_thread() {
    #[cfg(not(target_arch = "wasm32"))]
    let (prefix_recs, gap_recs) = (4_500usize, 4_500usize);
    #[cfg(target_arch = "wasm32")]
    let (prefix_recs, gap_recs) = (20usize, 20usize);

    // Case 1: Two invalid Phred+64 records across different batches -> earliest index wins!
    let mut two_bad = Vec::new();
    for i in 0..prefix_recs {
        two_bad.extend_from_slice(
            format!(
                "@ok_{i}\nACGTACGTACGTACGTACGTACGTACGTACGT\n+\nhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh\n"
            )
            .as_bytes(),
        );
    }
    let first_bad_idx = prefix_recs as u64;
    two_bad.extend_from_slice(b"@bad_early\nACGTACGT\n+\nhhh!hhhh\n");
    for i in 0..gap_recs {
        two_bad.extend_from_slice(
            format!(
                "@mid_{i}\nACGTACGTACGTACGTACGTACGTACGTACGT\n+\nhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh\n"
            )
            .as_bytes(),
        );
    }
    two_bad.extend_from_slice(b"@bad_late\nACGTACGT\n+\n#hhhhhhh\n");

    let cfg64 = Config {
        phred_offset: 64,
        ..Config::default()
    };
    for threads in [1usize, 2, 4, 8] {
        let mut out = Vec::new();
        let err = trim_reads(
            &two_bad[..],
            &mut out,
            &cfg64,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        match err {
            Error::InvalidQualityScore {
                phred_offset: 64,
                byte: b'!',
                record,
                position: 3,
            } => assert_eq!(record, first_bad_idx, "wrong record at threads={threads}"),
            other => panic!("unexpected error at threads={threads}: {other:?}"),
        }
    }

    // Case 2: Invalid Phred+64 BEFORE a malformed SeqIo record -> InvalidQualityScore wins!
    let mut bad_before_seqio =
        two_bad[..two_bad.len() - b"@bad_late\nACGTACGT\n+\n#hhhhhhh\n".len()].to_vec();
    bad_before_seqio.extend_from_slice(b"@broken_len\nACGT\n+\nhh\n");
    for threads in [1usize, 2, 4, 8] {
        let mut out = Vec::new();
        let err = trim_reads(
            &bad_before_seqio[..],
            &mut out,
            &cfg64,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidQualityScore {
                    record,
                    position: 3,
                    ..
                } if record == first_bad_idx
            ),
            "expected earliest InvalidQualityScore at threads={threads}, got {err:?}"
        );
    }

    // Case 3: Invalid Phred+64 BEFORE max_records limit -> InvalidQualityScore wins!
    let max_recs = prefix_recs + 5;
    for threads in [1usize, 2, 4, 8] {
        let mut out = Vec::new();
        let err = trim_reads(
            &two_bad[..],
            &mut out,
            &cfg64,
            &Limits::new(1024 * 1024, max_recs).with_threads(threads),
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidQualityScore {
                    record,
                    position: 3,
                    ..
                } if record == first_bad_idx
            ),
            "expected InvalidQualityScore before TooManyRecords at threads={threads}, got {err:?}"
        );
    }
}
