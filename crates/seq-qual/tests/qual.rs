//! Conformance, invariant, and edge-case tests for `moonwater.seq-qual` v0.1.0.

use std::io::BufReader;

use moonwater_seq_qual::{
    compute_qual_summary, parse_config, Config, Encoding, Error, Limits, QBin, QualSummary,
};

fn summarize(input: &[u8], encoding: Encoding) -> QualSummary {
    let cfg = Config::new(encoding);
    let s = compute_qual_summary(input, &cfg, &Limits::default()).unwrap();
    let chunked =
        compute_qual_summary(BufReader::with_capacity(1, input), &cfg, &Limits::default()).unwrap();
    assert_eq!(s, chunked, "1-byte BufReader diverged from slice input");
    s
}

#[test]
fn hand_derived_phred33_and_phred64_boundaries() {
    let fq33 = b"@read_1\nACGT\n+\n!5?I\n@read_2 empty\n\n+\n\n@read_3\nGGCCAT\n+\n@IIIII\n";
    let s33 = summarize(fq33, Encoding::Phred33);
    assert_eq!(s33.record_count, 3);
    assert_eq!(s33.empty_record_count, 1);
    assert_eq!(s33.total_bases, 10);
    assert_eq!(s33.min_q, Some(0));
    assert_eq!(s33.max_q, Some(40));
    assert_eq!(s33.median_q, Some(40));
    assert_eq!(s33.sum_q, 321);
    assert_eq!(s33.q20_bases, 9);
    assert_eq!(s33.q30_bases, 8);
    assert_eq!(
        s33.q_histogram,
        vec![
            QBin { q: 0, count: 1 },
            QBin { q: 20, count: 1 },
            QBin { q: 30, count: 1 },
            QBin { q: 31, count: 1 },
            QBin { q: 40, count: 6 },
        ]
    );
    assert_eq!(
        std::str::from_utf8(&s33.to_canonical_json()).unwrap(),
        r#"{"emptyRecordCount":1,"encoding":"phred33","maxQ":40,"medianQ":40,"minQ":0,"q20Bases":9,"q30Bases":8,"qHistogram":[{"count":1,"q":0},{"count":1,"q":20},{"count":1,"q":30},{"count":1,"q":31},{"count":6,"q":40}],"recordCount":3,"sumQ":321,"totalBases":10}"#
    );

    // Exact boundary scores: Q=0 ('!'), Q=19 ('4'), Q=20 ('5'), Q=29 ('>'), Q=30 ('?'), Q=93 ('~')
    let bounds = b"@b\nACGTAC\n+\n!45>?~\n";
    let sb = summarize(bounds, Encoding::Phred33);
    assert_eq!(sb.min_q, Some(0));
    assert_eq!(sb.max_q, Some(93));
    assert_eq!(sb.q20_bases, 4);
    assert_eq!(sb.q30_bases, 2);
    assert_eq!(sb.sum_q, 19 + 20 + 29 + 30 + 93);
    assert_eq!(sb.median_q, Some(20));

    // Phred64: '@' = 0, 'T' = 20, '^' = 30, 'h' = 40, '~' = 62
    let fq64 = b"@legacy_1\r\nACGTAC\r\n+\r\n@T^hhh\r\n";
    let s64 = summarize(fq64, Encoding::Phred64);
    assert_eq!(s64.record_count, 1);
    assert_eq!(s64.total_bases, 6);
    assert_eq!(s64.min_q, Some(0));
    assert_eq!(s64.max_q, Some(40));
    assert_eq!(s64.median_q, Some(30));
    assert_eq!(s64.sum_q, 170);
    assert_eq!(s64.q20_bases, 5);
    assert_eq!(s64.q30_bases, 4);
}

#[test]
fn empty_input_and_empty_records_emit_explicit_nulls() {
    let empty = summarize(b"", Encoding::Phred33);
    assert_eq!(empty.record_count, 0);
    assert_eq!(empty.empty_record_count, 0);
    assert_eq!(empty.total_bases, 0);
    assert_eq!(empty.min_q, None);
    assert_eq!(empty.max_q, None);
    assert_eq!(empty.median_q, None);
    assert_eq!(empty.mean_q(), None);
    assert_eq!(empty.q20_fraction(), None);
    assert_eq!(empty.q30_fraction(), None);
    assert!(empty.q_histogram.is_empty());

    let all_empty = summarize(b"@a\n\n+\n\n@b\n\n+\n\n", Encoding::Phred64);
    assert_eq!(all_empty.record_count, 2);
    assert_eq!(all_empty.empty_record_count, 2);
    assert_eq!(all_empty.total_bases, 0);
    assert_eq!(all_empty.min_q, None);
    assert_eq!(all_empty.max_q, None);
    assert_eq!(all_empty.median_q, None);
}

#[test]
fn rejects_phred33_bytes_under_phred64_and_invalid_configs() {
    let err = compute_qual_summary(
        &b"@ok\nAC\n+\nhh\n@bad\nACGT\n+\nhh!h\n"[..],
        &Config::new(Encoding::Phred64),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidQualityScore {
            encoding: Encoding::Phred64,
            byte: b'!',
            record: 1,
            position: 2,
        }
    ));

    // Config validation
    assert_eq!(
        parse_config(br#"{"encoding":"phred33"}"#).unwrap(),
        Config::new(Encoding::Phred33)
    );
    assert_eq!(
        parse_config(br#"{"encoding":"phred64"}"#).unwrap(),
        Config::new(Encoding::Phred64)
    );
    assert!(parse_config(b"{}").is_err());
    assert!(parse_config(br#"{"encoding":"auto"}"#).is_err());
    assert!(parse_config(br#"{"encoding":"phred33","extra":1}"#).is_err());
    assert!(parse_config(br#"{"encoding":"phred33","encoding":"phred64"}"#).is_err());
}

#[test]
fn randomized_invariants_and_order_invariance() {
    let mut seed: u64 = 0x9e3779b97f4a7c15;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for trial in 0..80 {
        let encoding = if trial % 2 == 0 {
            Encoding::Phred33
        } else {
            Encoding::Phred64
        };
        let offset = encoding.ascii_offset();
        let range = (126 - offset + 1) as u64;
        let n_recs = (next_u64() % 8) as usize;
        let mut records = Vec::with_capacity(n_recs);
        for r in 0..n_recs {
            let len = (next_u64() % 30) as usize;
            let mut qual = Vec::with_capacity(len);
            for _ in 0..len {
                qual.push(offset + (next_u64() % range) as u8);
            }
            let seq = vec![b'A'; len];
            let mut chunk = Vec::new();
            chunk.extend_from_slice(format!("@r{trial}_{r}\n").as_bytes());
            chunk.extend_from_slice(&seq);
            chunk.extend_from_slice(b"\n+\n");
            chunk.extend_from_slice(&qual);
            chunk.push(b'\n');
            records.push(chunk);
        }

        let fwd: Vec<u8> = records.iter().flatten().copied().collect();
        let rev: Vec<u8> = records.iter().rev().flatten().copied().collect();

        let sf = summarize(&fwd, encoding);
        let sr = summarize(&rev, encoding);
        assert_eq!(sf, sr, "record order changed summary on trial {trial}");

        let hist_sum: u64 = sf.q_histogram.iter().map(|b| b.count).sum();
        assert_eq!(hist_sum, sf.total_bases);
        assert!(sf.q30_bases <= sf.q20_bases);
        assert!(sf.q20_bases <= sf.total_bases);
        if sf.total_bases > 0 {
            let min_q = sf.min_q.unwrap();
            let med_q = sf.median_q.unwrap();
            let max_q = sf.max_q.unwrap();
            assert!(min_q <= med_q && med_q <= max_q);
        }
    }
}

fn make_multi_batch_fastq(encoding: Encoding, target_bytes: usize) -> Vec<u8> {
    let offset = encoding.ascii_offset();
    let range = (126 - offset + 1) as u64;
    let mut seed: u64 = 0x517c_c1b7_2722_0a95;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    let mut out = Vec::with_capacity(target_bytes + 4096);
    let mut rec_idx = 0usize;
    while out.len() < target_bytes {
        let len = match rec_idx % 200 {
            0 => 0,
            1 => 4,
            _ => 100 + (next_u64() % 180) as usize,
        };
        let mut qual = Vec::with_capacity(len);
        for _ in 0..len {
            qual.push(offset + (next_u64() % range) as u8);
        }
        out.extend_from_slice(format!("@read_{rec_idx}\n").as_bytes());
        out.extend(std::iter::repeat_n(b'A', len));
        out.extend_from_slice(b"\n+\n");
        out.extend_from_slice(&qual);
        out.push(b'\n');
        rec_idx += 1;
    }
    out
}

#[test]
fn parallel_threads_match_single_thread_bit_for_bit() {
    // threads = 0 must be rejected with InvalidConfig across all targets.
    let err0 = compute_qual_summary(
        &b"@r1\nACGT\n+\nIIII\n"[..],
        &Config::new(Encoding::Phred33),
        &Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert!(matches!(err0, Error::InvalidConfig(_)));

    // Empty input across Phred33 and Phred64 and threads = 1, 2, 4, 8.
    for encoding in [Encoding::Phred33, Encoding::Phred64] {
        let cfg = Config::new(encoding);
        let expected =
            compute_qual_summary(&b""[..], &cfg, &Limits::default().with_threads(1)).unwrap();
        for threads in [2usize, 4, 8] {
            let actual =
                compute_qual_summary(&b""[..], &cfg, &Limits::default().with_threads(threads))
                    .unwrap();
            assert_eq!(actual, expected);
            assert_eq!(actual.to_canonical_json(), expected.to_canonical_json());
        }
    }

    // Multi-MB FASTQ for both Phred33 and Phred64 across threads = 1, 2, 4, 8.
    for encoding in [Encoding::Phred33, Encoding::Phred64] {
        let fq = make_multi_batch_fastq(encoding, 1_400_000);
        let cfg = Config::new(encoding);
        let expected =
            compute_qual_summary(&fq[..], &cfg, &Limits::default().with_threads(1)).unwrap();
        let expected_json = expected.to_canonical_json();
        for threads in [2usize, 4, 8] {
            let actual =
                compute_qual_summary(&fq[..], &cfg, &Limits::default().with_threads(threads))
                    .unwrap();
            assert_eq!(
                actual, expected,
                "mismatch encoding={encoding:?} threads={threads}"
            );
            assert_eq!(actual.to_canonical_json(), expected_json);
        }
    }

    // 1-byte BufReader chunk invariance under threads = 4.
    let small = b"@r1\nACGT\n+\n!5?I\n@r2\n\n+\n\n@r3\nGGCC\n+\n@III\n";
    let cfg = Config::new(Encoding::Phred33);
    let expected =
        compute_qual_summary(&small[..], &cfg, &Limits::default().with_threads(1)).unwrap();
    let chunked = compute_qual_summary(
        BufReader::with_capacity(1, &small[..]),
        &cfg,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(chunked, expected);
    assert_eq!(chunked.to_canonical_json(), expected.to_canonical_json());
}

#[test]
fn parallel_error_precedence_matches_single_thread_across_batches() {
    let cfg = Config::new(Encoding::Phred64);
    let pad_seq = vec![b'A'; 280_000];
    let pad_qual = vec![b'h'; 280_000]; // 280 KiB -> distinct 256 KiB batches

    let append_pad = |buf: &mut Vec<u8>, name: &str| {
        buf.extend_from_slice(format!("@{name}\n").as_bytes());
        buf.extend_from_slice(&pad_seq);
        buf.extend_from_slice(b"\n+\n");
        buf.extend_from_slice(&pad_qual);
        buf.push(b'\n');
    };

    // 1. Multiple InvalidQualityScore errors across distinct batches -> earliest record wins.
    let mut multi_err = Vec::new();
    append_pad(&mut multi_err, "r0");
    multi_err.extend_from_slice(b"@r1_first_bad\nACGT\n+\nhh!h\n");
    append_pad(&mut multi_err, "r2");
    multi_err.extend_from_slice(b"@r3_later_bad\nACGT\n+\n#hhh\n");

    let exp_multi =
        compute_qual_summary(&multi_err[..], &cfg, &Limits::default().with_threads(1)).unwrap_err();
    assert!(matches!(
        exp_multi,
        Error::InvalidQualityScore {
            encoding: Encoding::Phred64,
            byte: b'!',
            record: 1,
            position: 2,
        }
    ));
    for threads in [2usize, 4, 8] {
        let act = compute_qual_summary(
            &multi_err[..],
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_multi.to_string());
    }

    // 2. InvalidQualityScore in earlier batch + SeqIo error in later batch -> InvalidQualityScore wins.
    let mut qual_before_io = Vec::new();
    append_pad(&mut qual_before_io, "r0");
    qual_before_io.extend_from_slice(b"@r1_bad_qual\nACGT\n+\nh\"hh\n");
    append_pad(&mut qual_before_io, "r2");
    qual_before_io.extend_from_slice(b"NOT_A_FASTQ_HEADER\nACGT\n+\nhhhh\n");

    let exp_qi = compute_qual_summary(
        &qual_before_io[..],
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(
        exp_qi,
        Error::InvalidQualityScore {
            byte: b'"',
            record: 1,
            position: 1,
            ..
        }
    ));
    for threads in [2usize, 4, 8] {
        let act = compute_qual_summary(
            &qual_before_io[..],
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_qi.to_string());
    }

    // 3. SeqIo error in earlier batch + InvalidQualityScore later -> SeqIo error wins.
    let mut io_before_qual = Vec::new();
    append_pad(&mut io_before_qual, "r0");
    io_before_qual.extend_from_slice(b"BROKEN_FASTQ\n@r1_bad_qual\nACGT\n+\n!hhh\n");
    let exp_iq = compute_qual_summary(
        &io_before_qual[..],
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(exp_iq, Error::SeqIo(_)));
    for threads in [2usize, 4, 8] {
        let act = compute_qual_summary(
            &io_before_qual[..],
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_iq.to_string());
    }
}
