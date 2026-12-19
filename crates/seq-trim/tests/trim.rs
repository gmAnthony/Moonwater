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
        ..Config::default()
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
        ..Config::default()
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

/// Independent textbook O(m * n) 2D Levenshtein DP oracle for Stage 3a + Stage 3b
/// Myers bit-vector equivalence verification.
fn dp_oracle_adapter_cut_len(
    seq: &[u8],
    adapter_upper: &[u8],
    min_overlap: usize,
    max_edits: usize,
) -> usize {
    let n = seq.len();
    let m = adapter_upper.len();
    let s: Vec<u8> = seq.iter().map(|b| b.to_ascii_uppercase()).collect();

    // Full semi-global DP table: D[i][j] = min_{0<=start<=j} edit_dist(A[0..i], s[start..j]).
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for i in 1..=m {
        for j in 1..=n {
            let sub = dp[i - 1][j - 1] + usize::from(adapter_upper[i - 1] != s[j - 1]);
            let del = dp[i - 1][j] + 1;
            let ins = dp[i][j - 1] + 1;
            dp[i][j] = sub.min(del).min(ins);
        }
    }

    // Exact global Levenshtein distance between A[0..p] and s[start..end].
    let global_dist = |p: usize, start: usize, end: usize| -> usize {
        let len = end - start;
        let mut prev: Vec<usize> = (0..=len).collect();
        let mut curr = vec![0usize; len + 1];
        for i in 1..=p {
            curr[0] = i;
            for j in 1..=len {
                let cost = usize::from(adapter_upper[i - 1] != s[start + j - 1]);
                curr[j] = (prev[j - 1] + cost).min(prev[j] + 1).min(curr[j - 1] + 1);
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        prev[len]
    };

    // Stage 3a: minimum edit distance <= max_edits, ties broken by leftmost end_pos.
    let mut best_dist = max_edits + 1;
    let mut best_end = 0usize;
    for (end_pos, &dist) in dp[m].iter().enumerate().skip(1) {
        if dist < best_dist {
            best_dist = dist;
            best_end = end_pos;
        }
    }
    if best_dist <= max_edits {
        let max_len = best_end.min(m + best_dist);
        let mut best_len = None;
        for l in 1..=max_len {
            if global_dist(m, best_end - l, best_end) == best_dist {
                best_len = Some(l);
            }
        }
        if let Some(l) = best_len {
            return best_end - l;
        }
    }

    // Stage 3b: partial 3' suffix-prefix overlap with proportional floor(k * p / m) cap.
    if n >= min_overlap && min_overlap < m {
        for p in (min_overlap..m).rev() {
            let budget = (max_edits * p) / m;
            let dist = dp[p][n];
            if dist <= budget {
                let max_len = n.min(p + dist);
                let mut best_len = None;
                for l in 1..=max_len {
                    if global_dist(p, n - l, n) == dist {
                        best_len = Some(l);
                    }
                }
                if let Some(l) = best_len {
                    if l >= min_overlap {
                        return n - l;
                    }
                }
            }
        }
    }

    n
}

#[test]
fn poly_g_two_color_trimming_and_adapter_interaction() {
    // 1. Exact contiguous poly-G tail (polyGMinLen=6, polyGMaxMismatches=0).
    let cfg = parse_config(br#"{"phredOffset":33,"polyGMinLen":6,"minLength":1}"#).unwrap();
    // 6 trailing Gs trimmed (case-insensitive); 5 trailing Gs kept; trailing A blocks exact trim.
    let q = |n: usize| vec![b'I'; n];
    assert_eq!(
        trim_read_bounds(b"ACGTacGGGGgg", &q(12), &cfg, 0).unwrap(),
        Some((0, 6))
    );
    assert_eq!(
        trim_read_bounds(b"ACGTACGGGGG", &q(11), &cfg, 0).unwrap(),
        Some((0, 11))
    );
    assert_eq!(
        trim_read_bounds(b"ACGTGGGGGGGA", &q(12), &cfg, 0).unwrap(),
        Some((0, 12))
    );

    // 2. Mismatch-tolerant poly-G tail (polyGMinLen=8, polyGMaxMismatches=1) starts on G.
    let cfg_mm =
        parse_config(br#"{"phredOffset":33,"polyGMinLen":8,"polyGMaxMismatches":1,"minLength":1}"#)
            .unwrap();
    // "ACGTAC" + "GGGGAGGGG" (9 bp, 1 mismatch 'A', anchored at 'G' idx 6).
    assert_eq!(
        trim_read_bounds(b"ACGTACGGGGAGGGG", &q(15), &cfg_mm, 0).unwrap(),
        Some((0, 6))
    );
    // Biological 'T' before 8 exact Gs is NOT trimmed because tail must start on G.
    assert_eq!(
        trim_read_bounds(b"AAAATGGGGGGGG", &q(13), &cfg_mm, 0).unwrap(),
        Some((0, 5))
    );

    // 3. Stage order: poly-G trims dark-cycle tail BEFORE 3' adapter trimming exposes partial adapter.
    // Read = insert("ACGTACGT") + partial_adapter("AGATC") + dark_cycle_polyG("GGGGGGGGGG").
    let cfg_both = parse_config(
        br#"{
            "phredOffset":33,
            "polyGMinLen":10,
            "adapter3Prime":"AGATCGGAAG",
            "adapterMinOverlap":5,
            "minLength":4
        }"#,
    )
    .unwrap();
    let seq = b"ACGTACGTAGATCGGGGGGGGGG";
    assert_eq!(
        trim_read_bounds(seq, &q(seq.len()), &cfg_both, 0).unwrap(),
        Some((0, 8))
    );
}

#[test]
fn myers_adapter_matching_handles_sub_ins_del_tiebreaks_and_partial_overlaps() {
    let q = |n: usize| vec![b'I'; n];
    let cfg = parse_config(
        br#"{
            "phredOffset":33,
            "adapter3Prime":"AGATCGGAAG",
            "adapterMinOverlap":5,
            "adapterMaxEdits":1,
            "minLength":0
        }"#,
    )
    .unwrap();

    // 1 substitution inside full adapter: "AGTTCGGAAg" -> cut before adapter at 6.
    let s_sub = b"TTTTTTAGTTCGGAAGCCC";
    assert_eq!(
        trim_read_bounds(s_sub, &q(s_sub.len()), &cfg, 0).unwrap(),
        Some((0, 6))
    );
    // 1 deletion inside full adapter: "AGACGGAAG" (missing T) -> cut at 6.
    let s_del = b"TTTTTTAGACGGAAGCCC";
    assert_eq!(
        trim_read_bounds(s_del, &q(s_del.len()), &cfg, 0).unwrap(),
        Some((0, 6))
    );
    // 1 insertion inside full adapter: "AGATCCGAAG" -> "AGATCGGAAAG" -> cut at 6.
    let s_ins = b"TTTTTTAGATCCGGAAGCCC";
    assert_eq!(
        trim_read_bounds(s_ins, &q(s_ins.len()), &cfg, 0).unwrap(),
        Some((0, 6))
    );
    // Exact 0-edit hit later beats an earlier 1-edit spurious hit!
    let s_exact_beats_noisy = b"CCAGTTCGGAAGTTTTAGATCGGAAGAA";
    assert_eq!(
        trim_read_bounds(s_exact_beats_noisy, &q(s_exact_beats_noisy.len()), &cfg, 0).unwrap(),
        Some((0, 16))
    );

    // Partial overlap with proportional edit cap: m=20, k=2 -> p=10..19 allows 1 edit, p=5..9 allows 0.
    let cfg20 = parse_config(
        br#"{
            "phredOffset":33,
            "adapter3Prime":"AGATCGGAAGAGCACACGTCT",
            "adapterMinOverlap":5,
            "adapterMaxEdits":2,
            "minLength":0
        }"#,
    )
    .unwrap();
    // 11-bp partial 3' overlap with 1 substitution (A->T at pos 2): budget = floor(2*11/21)=1 -> trimmed!
    let s_partial_1edit = b"CCCCCCAGTTCGGAAGA";
    assert_eq!(
        trim_read_bounds(s_partial_1edit, &q(s_partial_1edit.len()), &cfg20, 0).unwrap(),
        Some((0, 6))
    );
    // 6-bp partial 3' overlap with 1 substitution: budget = floor(2*6/21)=0 -> NOT trimmed!
    let s_short_noisy = b"CCCCCCAGTTCG";
    assert_eq!(
        trim_read_bounds(s_short_noisy, &q(s_short_noisy.len()), &cfg20, 0).unwrap(),
        Some((0, s_short_noisy.len()))
    );
}

#[test]
fn myers_bitvector_matches_independent_2d_dp_oracle_exhaustively_up_to_64bp() {
    // Deterministic SplitMix64 PRNG (zero external deps).
    let mut state: u64 = 0x5EED_CAFE_1234_9876;
    let mut next_u64 = || -> u64 {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let bases = *b"ACGT";

    for &adapter_len in &[2usize, 5, 10, 16, 33, 63, 64] {
        let mut adapter_bytes = vec![0u8; adapter_len];
        for b in &mut adapter_bytes {
            *b = bases[(next_u64() & 3) as usize];
        }
        let adapter_str = String::from_utf8(adapter_bytes.clone()).unwrap();
        let max_k = (adapter_len - 1).min(4);
        for k in 1..=max_k {
            let min_ov = 3usize.min(adapter_len);
            let cfg = Config {
                phred_offset: 33,
                adapter_3_prime: Some(adapter_str.clone()),
                adapter_min_overlap: min_ov as u64,
                adapter_max_edits: k as u64,
                min_length: 0,
                ..Config::default()
            };
            for case in 0..25 {
                let mut read = Vec::new();
                let prefix_len = (next_u64() % 30) as usize;
                for _ in 0..prefix_len {
                    read.push(bases[(next_u64() & 3) as usize]);
                }
                // Mix pure random reads, mutated full adapters, and mutated partial 3' suffixes.
                match case % 4 {
                    0 => {
                        // Mutated full adapter + random tail.
                        let mut mut_a = adapter_bytes.clone();
                        for _ in 0..k {
                            let op = next_u64() % 3;
                            if op == 0 && !mut_a.is_empty() {
                                let idx = (next_u64() as usize) % mut_a.len();
                                mut_a[idx] = bases[(next_u64() & 3) as usize];
                            } else if op == 1 && mut_a.len() > 1 {
                                let idx = (next_u64() as usize) % mut_a.len();
                                mut_a.remove(idx);
                            } else {
                                let idx = (next_u64() as usize) % (mut_a.len() + 1);
                                mut_a.insert(idx, bases[(next_u64() & 3) as usize]);
                            }
                        }
                        read.extend_from_slice(&mut_a);
                        let tail_len = (next_u64() % 12) as usize;
                        for _ in 0..tail_len {
                            read.push(bases[(next_u64() & 3) as usize]);
                        }
                    }
                    1 => {
                        // Mutated partial 3' suffix of adapter.
                        let ov = (min_ov + ((next_u64() as usize) % adapter_len)).min(adapter_len);
                        let mut part = adapter_bytes[..ov].to_vec();
                        if !part.is_empty() && (next_u64() & 1) == 0 {
                            let idx = (next_u64() as usize) % part.len();
                            part[idx] = bases[(next_u64() & 3) as usize];
                        }
                        read.extend_from_slice(&part);
                    }
                    2 => {
                        // Exact full adapter preceded by a noisy copy.
                        let mut noisy = adapter_bytes.clone();
                        noisy[0] = bases[((next_u64() & 3) as usize + 1) & 3];
                        read.extend_from_slice(&noisy);
                        read.extend_from_slice(b"TTTT");
                        read.extend_from_slice(&adapter_bytes);
                    }
                    _ => {
                        // Pure random DNA (tests false-positive / empty / short reads).
                        let extra = (next_u64() % 40) as usize;
                        for _ in 0..extra {
                            read.push(bases[(next_u64() & 3) as usize]);
                        }
                    }
                }
                let qual = vec![b'I'; read.len()];
                let got = trim_read_bounds(&read, &qual, &cfg, 0)
                    .unwrap()
                    .map(|(_, hi)| hi)
                    .unwrap();
                let want = dp_oracle_adapter_cut_len(&read, &adapter_bytes, min_ov, k);
                assert_eq!(
                    got,
                    want,
                    "Myers != 2D DP for m={adapter_len}, k={k}, case={case}, adapter={adapter_str}, read={}",
                    String::from_utf8_lossy(&read)
                );
            }
        }
    }
}

#[test]
fn rejects_invalid_poly_g_and_myers_configs_and_preserves_parallel_and_stream_parity() {
    use moonwater_seq_trim::TrimStream;

    for bad in [
        br#"{"phredOffset":33,"polyGMinLen":0}"#.as_slice(),
        br#"{"phredOffset":33,"polyGMaxMismatches":1}"#.as_slice(),
        br#"{"phredOffset":33,"polyGMinLen":5,"polyGMaxMismatches":5}"#.as_slice(),
        br#"{"phredOffset":33,"adapterMaxEdits":1}"#.as_slice(),
        br#"{"phredOffset":33,"adapter3Prime":"ACGT","adapterMaxEdits":4}"#.as_slice(),
        br#"{"phredOffset":33,"adapter3Prime":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","adapterMaxEdits":1}"#.as_slice(),
        br#"{"phredOffset":33,"adapter3Prime":"ACGTACGT","adapterMaxEdits":64}"#.as_slice(),
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {}",
            String::from_utf8_lossy(bad)
        );
    }

    // Parallel (1T vs 2T vs 4T) and TrimStream (1-byte chunks) exact parity with poly-G + Myers + Mott.
    let cfg = parse_config(
        br#"{
            "phredOffset":33,
            "polyGMinLen":8,
            "polyGMaxMismatches":1,
            "adapter3Prime":"AGATCGGAAGAGC",
            "adapterMinOverlap":5,
            "adapterMaxEdits":2,
            "qualityTrimMode":"mott",
            "qualityThreshold":20,
            "minLength":6
        }"#,
    )
    .unwrap();

    let mut payload = Vec::new();
    for i in 0..4000usize {
        match i % 3 {
            0 => payload.extend_from_slice(
                format!("@r{i}\nACGTACGTACGTAGTTCGGAAGAGCGGGGGGGGGG\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n").as_bytes(),
            ),
            1 => payload.extend_from_slice(
                format!("@r{i}\nTTTTCCCCAAAAAGATCGGAAAGGGGGAGGGG\n+\nIIIIIIIIIIII!!!!!!!!!!!!!!!!!!!!\n").as_bytes(),
            ),
            _ => payload.extend_from_slice(
                format!("@r{i}\nGGGGCCCCAAAATTTTGGGCCC\n+\nIIIIIIIIIIIIIIIIIIIIII\n").as_bytes(),
            ),
        }
    }

    let mut out_1t = Vec::new();
    let rep_1t = trim_reads(&payload[..], &mut out_1t, &cfg, &Limits::default()).unwrap();
    for threads in [2usize, 4] {
        let mut out_nt = Vec::new();
        let rep_nt = trim_reads(
            &payload[..],
            &mut out_nt,
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap();
        assert_eq!(out_nt, out_1t, "1T != {threads}T mismatch");
        assert_eq!(rep_nt, rep_1t, "1T != {threads}T report mismatch");
    }

    // Streaming 1-byte chunk parity on a prefix slice.
    let sample = &payload[..payload.len().min(4096)];
    let mut sync_out = Vec::new();
    // Trim to a clean record boundary for slice test: use first 12 records.
    let mut small = Vec::new();
    for line in sample.split_inclusive(|&b| b == b'\n').take(48) {
        small.extend_from_slice(line);
    }
    let sync_rep = trim_reads(&small[..], &mut sync_out, &cfg, &Limits::default()).unwrap();
    let mut stream = TrimStream::new(cfg, &Limits::default()).unwrap();
    let mut stream_out = Vec::new();
    for b in &small {
        stream
            .push(std::slice::from_ref(b), &mut stream_out)
            .unwrap();
    }
    let stream_rep = stream.finish(&mut stream_out).unwrap();
    assert_eq!(stream_out, sync_out);
    assert_eq!(stream_rep, sync_rep);
}

#[test]
fn umi_extraction_5prime_3prime_spacer_headers_and_parallel_parity() {
    // 1. 5' UMI (len=4) + spacer (skip=2) + Casava description preservation + adapter trim.
    let cfg_5p = parse_config(
        br#"{
            "phredOffset":33,
            "umiLength":4,
            "umiSkip":2,
            "umiReadEnd":"5prime",
            "umiHeaderSeparator":"_",
            "adapter3Prime":"AGATCGGAAG",
            "minLength":4
        }"#,
    )
    .unwrap();
    let fq = b"@read1 1:N:0:ATCACG\nACGTTTGCTAGCTAAGATCGG\n+\nIIIIIIIIIIIIIIIIIIIII\n\
@read2\tcomment\nCCCAA\n+\nIIIII\n\
@read3\nTTTTGGACGTACGT\n+\nIIIIIIIIIIIIII\n";
    let mut out = Vec::new();
    let rep = trim_reads(&fq[..], &mut out, &cfg_5p, &Limits::default()).unwrap();
    assert_eq!(rep.records_read, 3);
    assert_eq!(rep.records_kept, 2);
    assert_eq!(rep.records_dropped, 1);
    assert_eq!(
        out,
        b"@read1_ACGT 1:N:0:ATCACG\nGCTAGCTA\n+\nIIIIIIII\n\
@read3_TTTT\nACGTACGT\n+\nIIIIIIII\n"
    );

    // 2. 3' UMI (len=4) + spacer (skip=1) + custom separator ":UMI:".
    let cfg_3p = parse_config(
        br#"{
            "phredOffset":33,
            "umiLength":4,
            "umiSkip":1,
            "umiReadEnd":"3prime",
            "umiHeaderSeparator":":UMI:",
            "minLength":4
        }"#,
    )
    .unwrap();
    let fq3 = b"@rA desc\nGCTAGCTANACGT\n+\nIIIIIIIIIIIII\n";
    let mut out3 = Vec::new();
    trim_reads(&fq3[..], &mut out3, &cfg_3p, &Limits::default()).unwrap();
    assert_eq!(out3, b"@rA:UMI:ACGT desc\nGCTAGCTA\n+\nIIIIIIII\n");

    // 3. Invalid Phred byte inside extracted UMI still fails closed (Stage 1 runs first).
    let bad_umi_q = b"@r1\nACGTACGTACGT\n+\n!IIIIIIIIIII\n";
    let mut dummy = Vec::new();
    let err = trim_reads(
        &bad_umi_q[..],
        &mut dummy,
        &parse_config(br#"{"phredOffset":64,"umiLength":4}"#).unwrap(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidQualityScore { position: 0, .. }
    ));

    // 4. Multi-thread and push-streaming byte parity with UMI enabled.
    let mut many = Vec::new();
    for i in 0..1000usize {
        many.extend_from_slice(
            format!("@r{i} 1:N:0:AA\nACGTTTGCTAGCTAGATCGG\n+\nIIIIIIIIIIIIIIIIIIII\n").as_bytes(),
        );
    }
    let mut out_1t = Vec::new();
    trim_reads(&many[..], &mut out_1t, &cfg_5p, &Limits::default()).unwrap();
    let mut out_4t = Vec::new();
    trim_reads(
        &many[..],
        &mut out_4t,
        &cfg_5p,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(out_4t, out_1t);

    let mut stream = moonwater_seq_trim::TrimStream::new(cfg_5p, &Limits::default()).unwrap();
    let mut stream_out = Vec::new();
    for chunk in fq.chunks(3) {
        stream.push(chunk, &mut stream_out).unwrap();
    }
    stream.finish(&mut stream_out).unwrap();
    assert_eq!(stream_out, out);

    // 5. Invalid UMI configs fail closed.
    assert!(parse_config(br#"{"phredOffset":33,"umiSkip":2}"#).is_err());
    assert!(parse_config(br#"{"phredOffset":33,"umiLength":65}"#).is_err());
    assert!(parse_config(br#"{"phredOffset":33,"umiReadEnd":"middle"}"#).is_err());
    assert!(parse_config(br#"{"phredOffset":33,"umiHeaderSeparator":" "}"#).is_err());
    assert!(parse_config(br#"{"phredOffset":33,"umiHeaderSeparator":""}"#).is_err());
}
