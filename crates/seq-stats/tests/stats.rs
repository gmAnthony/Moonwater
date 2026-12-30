//! Contract conformance, hand-derived exact cases, N50 boundaries, invariants,
//! chunk-size invariance, and error tests for `moonwater-seq-stats`.

use std::io::BufReader;

use moonwater_seq_stats::{
    compute_stats, parse_config, BaseCounts, Config, Error, Format, Limits, Stats,
};
use moonwater_seqio::ErrorKind;

fn fasta(input: &[u8]) -> Stats {
    compute_stats(input, &Config::new(Format::Fasta), &Limits::default()).unwrap()
}

fn fastq(input: &[u8]) -> Stats {
    compute_stats(input, &Config::new(Format::Fastq), &Limits::default()).unwrap()
}

#[test]
fn empty_input_yields_null_summary_fields() {
    for fmt in [Format::Fasta, Format::Fastq] {
        let stats = compute_stats(&b""[..], &Config::new(fmt), &Limits::default()).unwrap();
        assert_eq!(stats.record_count, 0);
        assert_eq!(stats.empty_record_count, 0);
        assert_eq!(stats.total_bases, 0);
        assert_eq!(stats.min_length, None);
        assert_eq!(stats.max_length, None);
        assert_eq!(stats.n50, None);
        assert_eq!(stats.l50, None);
        assert_eq!(stats.gc_bases, 0);
        assert_eq!(stats.called_bases, 0);
        assert_eq!(stats.base_counts, BaseCounts::default());
        assert_eq!(stats.mean_length(), None);
        assert_eq!(stats.gc_fraction_total(), None);
        assert_eq!(stats.gc_fraction_called(), None);
        assert_eq!(
            String::from_utf8(stats.to_canonical_json()).unwrap(),
            r#"{"baseCounts":{"a":0,"c":0,"g":0,"n":0,"other":0,"t":0,"u":0},"calledBases":0,"emptyRecordCount":0,"gcBases":0,"l50":null,"maxLength":null,"minLength":null,"n50":null,"recordCount":0,"totalBases":0}"#
        );
    }
}

#[test]
fn all_empty_records_distinguish_zero_length_from_undefined_n50() {
    let stats = fasta(b">empty1\n>empty2\n");
    assert_eq!(stats.record_count, 2);
    assert_eq!(stats.empty_record_count, 2);
    assert_eq!(stats.total_bases, 0);
    assert_eq!(stats.min_length, Some(0));
    assert_eq!(stats.max_length, Some(0));
    assert_eq!(stats.n50, None);
    assert_eq!(stats.l50, None);
    assert_eq!(stats.mean_length(), Some(0.0));
    assert_eq!(stats.gc_fraction_total(), None);
    assert_eq!(stats.gc_fraction_called(), None);
}

#[test]
fn hand_derived_n50_and_l50_boundaries() {
    // [6, 4]: total=10, half=5 -> 6 >= 5 => N50=6, L50=1
    let s1 = fasta(b">a\nAAAAAA\n>b\nCCCC\n");
    assert_eq!((s1.n50, s1.l50), (Some(6), Some(1)));

    // [5, 5]: total=10, half=5 -> 5 >= 5 => N50=5, L50=1
    let s2 = fasta(b">a\nAAAAA\n>b\nCCCCC\n");
    assert_eq!((s2.n50, s2.l50), (Some(5), Some(1)));

    // [4, 4, 2]: total=10, half=5 -> 4 < 5, 4+4=8 >= 5 => N50=4, L50=2
    let s3 = fasta(b">s1\nAA\n>s2\nCCCC\n>s3\nGGGG\n");
    assert_eq!((s3.n50, s3.l50), (Some(4), Some(2)));

    // Odd total [5, 3, 1]: total=9, ceil(9/2)=5 -> 5*2=10 >= 9 => N50=5, L50=1
    let s4 = fasta(b">s1\nA\n>s2\nCCC\n>s3\nGGGGG\n");
    assert_eq!((s4.n50, s4.l50), (Some(5), Some(1)));

    // Odd total [4, 3, 2]: total=9, ceil(9/2)=5 -> 4*2=8 < 9, (4+3)*2=14 >= 9 => N50=3, L50=2
    let s5 = fasta(b">s1\nAA\n>s2\nCCC\n>s3\nGGGG\n");
    assert_eq!((s5.n50, s5.l50), (Some(3), Some(2)));

    // Mix of empty and non-empty records: empty records count toward record_count and min_length=0
    let s6 = fasta(b">e\n>x\nACGT\n");
    assert_eq!(s6.record_count, 2);
    assert_eq!(s6.empty_record_count, 1);
    assert_eq!(s6.min_length, Some(0));
    assert_eq!(s6.max_length, Some(4));
    assert_eq!((s6.n50, s6.l50), (Some(4), Some(1)));
}

#[test]
fn base_composition_case_rna_and_iupac_other() {
    // GGCCNNNNNN: 4 GC, 6 N, 0 ATU => total GC=0.4, called GC=1.0
    let gapped = fasta(b">contig1\nGGCCNNNNNN\n");
    assert_eq!(gapped.gc_bases, 4);
    assert_eq!(gapped.called_bases, 4);
    assert_eq!(gapped.total_bases, 10);
    assert!((gapped.gc_fraction_total().unwrap() - 0.4).abs() < 1e-12);
    assert!((gapped.gc_fraction_called().unwrap() - 1.0).abs() < 1e-12);

    // Mixed case DNA + RNA + N + IUPAC/gap
    let mixed = fasta(b">mix\r\nAaCcGgTtUuNnRY-\r\n");
    assert_eq!(
        mixed.base_counts,
        BaseCounts {
            a: 2,
            c: 2,
            g: 2,
            t: 2,
            u: 2,
            n: 2,
            other: 3,
        }
    );
    assert_eq!(mixed.gc_bases, 4);
    assert_eq!(mixed.called_bases, 10);
    assert_eq!(mixed.total_bases, 15);

    // All-N sequence: gc_fraction_total is 0.0, gc_fraction_called is None
    let all_n = fasta(b">gap\nNNN\n");
    assert_eq!(all_n.gc_fraction_total(), Some(0.0));
    assert_eq!(all_n.gc_fraction_called(), None);
}

#[test]
fn fastq_counts_sequences_not_quality_lines() {
    let input = b"@r1\nACGT\n+r1\n@@@@\n@r2\nGGCCNN\n+\nIIIIII\n";
    let stats = fastq(input);
    assert_eq!(stats.record_count, 2);
    assert_eq!(stats.total_bases, 10);
    assert_eq!(stats.min_length, Some(4));
    assert_eq!(stats.max_length, Some(6));
    assert_eq!(stats.n50, Some(6));
    assert_eq!(stats.l50, Some(1));
    assert_eq!(stats.gc_bases, 6);
    assert_eq!(stats.called_bases, 8);
    assert_eq!(stats.base_counts.n, 2);
    assert_eq!(stats.base_counts.other, 0);
}

#[test]
fn config_parser_accepts_valid_and_rejects_malformed() {
    assert_eq!(
        parse_config(br#"{"format":"fasta"}"#).unwrap(),
        Config::new(Format::Fasta)
    );
    assert_eq!(
        parse_config(b" { \"format\" : \"fastq\" } \n").unwrap(),
        Config::new(Format::Fastq)
    );

    for bad in [
        &b"{}"[..],
        br#"{"format":"bam"}"#,
        br#"{"format":"fasta","extra":"x"}"#,
        br#"{"format":"fasta","format":"fasta"}"#,
        br#"{"format":{"name":"fasta"}}"#,
        br#"{"format":"fasta"} trailing"#,
        b"\xff\xfe",
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)), "{bad:?} -> {err}");
    }
}

#[test]
fn execution_limits_are_enforced_without_truncation() {
    let input: &[u8] = b">a\nAC\n>b\nGT\n>c\nAA\n";
    let err = compute_stats(input, &Config::new(Format::Fasta), &Limits::new(1024, 2)).unwrap_err();
    assert!(matches!(err, Error::TooManyRecords { limit: 2 }));
    assert!(err.is_limit());

    let err = compute_stats(input, &Config::new(Format::Fasta), &Limits::new(2, 100)).unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::SeqIo(ref e) if matches!(e.kind(), ErrorKind::RecordTooLarge { limit: 2 })
    ));
}

#[test]
fn malformed_and_compressed_inputs_return_seqio_errors() {
    let gzip = [0x1f, 0x8b, 0x08, 0x00, 0x00];
    let err =
        compute_stats(&gzip[..], &Config::new(Format::Fasta), &Limits::default()).unwrap_err();
    assert!(!err.is_limit());
    assert!(matches!(err, Error::SeqIo(e) if e.kind() == ErrorKind::CompressedInput));

    // FASTQ fed as FASTA fails cleanly as MissingHeader.
    let err = compute_stats(
        &b"@r1\nACGT\n+\nIIII\n"[..],
        &Config::new(Format::Fasta),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::SeqIo(e) if e.kind() == ErrorKind::MissingHeader));
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn randomized_invariants_order_and_chunk_invariance() {
    let alphabet = b"ACGTUNacgtunRYKMSW-";
    let mut rng = Rng(0x1234_5678_9abc_def0);

    for _ in 0..200 {
        let n_recs = rng.below(15);
        let mut recs: Vec<Vec<u8>> = Vec::with_capacity(n_recs);
        for _ in 0..n_recs {
            let len = rng.below(40);
            let seq: Vec<u8> = (0..len)
                .map(|_| alphabet[rng.below(alphabet.len())])
                .collect();
            recs.push(seq);
        }

        let mut forward = Vec::new();
        for (i, seq) in recs.iter().enumerate() {
            forward.extend_from_slice(format!(">r{i}\n").as_bytes());
            // Wrap at varying line widths to exercise streaming concatenation.
            let wrap = 1 + rng.below(12);
            for chunk in seq.chunks(wrap) {
                forward.extend_from_slice(chunk);
                forward.push(b'\n');
            }
        }

        let mut reversed = Vec::new();
        for (i, seq) in recs.iter().rev().enumerate() {
            reversed.extend_from_slice(format!(">rev{i}\n").as_bytes());
            reversed.extend_from_slice(seq);
            reversed.push(b'\n');
        }

        let s_fwd = fasta(&forward);
        let s_rev = fasta(&reversed);
        let s_1b = compute_stats(
            BufReader::with_capacity(1, &forward[..]),
            &Config::new(Format::Fasta),
            &Limits::default(),
        )
        .unwrap();

        // Order invariance and 1-byte buffer chunk invariance.
        assert_eq!(s_fwd, s_rev);
        assert_eq!(s_fwd, s_1b);
        assert_eq!(s_fwd.to_canonical_json(), s_1b.to_canonical_json());

        // Exact conservation invariants.
        let b = s_fwd.base_counts;
        assert_eq!(
            b.a + b.c + b.g + b.t + b.u + b.n + b.other,
            s_fwd.total_bases
        );
        assert_eq!(s_fwd.gc_bases, b.g + b.c);
        assert_eq!(s_fwd.called_bases, b.a + b.c + b.g + b.t + b.u);
        assert_eq!(s_fwd.record_count, n_recs as u64);

        if s_fwd.record_count > 0 {
            let min = s_fwd.min_length.unwrap();
            let max = s_fwd.max_length.unwrap();
            assert!(min <= max);
            assert!(min * s_fwd.record_count <= s_fwd.total_bases);
            assert!(s_fwd.total_bases <= max * s_fwd.record_count);
        }
        if s_fwd.total_bases > 0 {
            let n50 = s_fwd.n50.unwrap();
            let l50 = s_fwd.l50.unwrap();
            assert!(s_fwd.min_length.unwrap() <= n50 && n50 <= s_fwd.max_length.unwrap());
            assert!(1 <= l50 && l50 <= s_fwd.record_count);
        } else {
            assert_eq!(s_fwd.n50, None);
            assert_eq!(s_fwd.l50, None);
        }
    }
}

fn make_multi_batch_seq_input(format: Format, target_bytes: usize) -> Vec<u8> {
    let alphabet = b"ACGTUNacgtunRYKMSW-";
    let mut rng = Rng(0x243f_6a88_85a3_08d3);
    let mut out = Vec::with_capacity(target_bytes + 4096);
    let mut rec_idx = 0usize;
    while out.len() < target_bytes {
        let len = match rec_idx % 200 {
            0 => 160_000,
            1 => 0,
            2 => 5,
            _ => 80 + rng.below(240),
        };
        let mut seq = Vec::with_capacity(len);
        for _ in 0..len {
            seq.push(alphabet[rng.below(alphabet.len())]);
        }
        match format {
            Format::Fasta => {
                out.extend_from_slice(format!(">contig_{rec_idx}\n").as_bytes());
                if !seq.is_empty() {
                    out.extend_from_slice(&seq);
                    out.push(b'\n');
                }
            }
            Format::Fastq => {
                out.extend_from_slice(format!("@read_{rec_idx}\n").as_bytes());
                out.extend_from_slice(&seq);
                out.extend_from_slice(b"\n+\n");
                out.extend(std::iter::repeat_n(b'I', seq.len()));
                out.push(b'\n');
            }
        }
        rec_idx += 1;
    }
    out
}

#[test]
fn parallel_threads_match_single_thread_bit_for_bit() {
    // threads = 0 must be rejected with InvalidConfig across all targets.
    let err0 = compute_stats(
        &b">a\nACGT\n"[..],
        &Config::new(Format::Fasta),
        &Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert!(matches!(err0, Error::InvalidConfig(_)));

    // Empty input for both FASTA and FASTQ across threads = 1, 2, 4, 8.
    for format in [Format::Fasta, Format::Fastq] {
        let cfg = Config::new(format);
        let expected = compute_stats(&b""[..], &cfg, &Limits::default().with_threads(1)).unwrap();
        for threads in [2usize, 4, 8] {
            let actual =
                compute_stats(&b""[..], &cfg, &Limits::default().with_threads(threads)).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(actual.to_canonical_json(), expected.to_canonical_json());
        }
    }

    // Multi-MB FASTA and FASTQ across threads = 1, 2, 4, 8.
    for format in [Format::Fasta, Format::Fastq] {
        let input = make_multi_batch_seq_input(format, 1_400_000);
        let cfg = Config::new(format);
        let expected = compute_stats(&input[..], &cfg, &Limits::default().with_threads(1)).unwrap();
        let expected_json = expected.to_canonical_json();
        for threads in [2usize, 4, 8] {
            let actual =
                compute_stats(&input[..], &cfg, &Limits::default().with_threads(threads)).unwrap();
            assert_eq!(
                actual, expected,
                "mismatch format={format:?} threads={threads}"
            );
            assert_eq!(actual.to_canonical_json(), expected_json);
        }
    }

    // 1-byte BufReader chunk invariance under threads = 4.
    let fq = b"@r1\nACGTACGTn\n+\nIIIIIIIII\n@r2\n\n+\n\n@r3\nGGCCUU\n+\nIIIIII\n";
    let cfg = Config::new(Format::Fastq);
    let expected = compute_stats(&fq[..], &cfg, &Limits::default().with_threads(1)).unwrap();
    let chunked = compute_stats(
        BufReader::with_capacity(1, &fq[..]),
        &cfg,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(chunked, expected);
    assert_eq!(chunked.to_canonical_json(), expected.to_canonical_json());
}

#[test]
fn parallel_max_records_and_malformed_input_match_single_thread() {
    let input = make_multi_batch_seq_input(Format::Fasta, 700_000);
    let cfg = Config::new(Format::Fasta);
    let full = compute_stats(&input[..], &cfg, &Limits::default().with_threads(1)).unwrap();
    let total_recs = full.record_count as usize;
    assert!(total_recs > 10);

    // Exact boundary succeeds across all thread counts.
    let lim_ok = Limits::new(1024 * 1024, total_recs);
    for threads in [2usize, 4, 8] {
        let act = compute_stats(&input[..], &cfg, &lim_ok.with_threads(threads)).unwrap();
        assert_eq!(act, full);
    }

    // Limit `total_recs - 1` fails with TooManyRecords across all thread counts.
    let lim_fail = Limits::new(1024 * 1024, total_recs - 1);
    let exp_err = compute_stats(&input[..], &cfg, &lim_fail.with_threads(1)).unwrap_err();
    assert!(matches!(exp_err, Error::TooManyRecords { limit } if limit == total_recs - 1));
    for threads in [2usize, 4, 8] {
        let act_err = compute_stats(&input[..], &cfg, &lim_fail.with_threads(threads)).unwrap_err();
        assert_eq!(act_err.to_string(), exp_err.to_string());
    }

    // Malformed FASTA after >300 KiB matches single-thread error.
    let mut bad = make_multi_batch_seq_input(Format::Fasta, 320_000);
    bad.extend_from_slice(b";invalid_comment_line\nACGT\n");
    let exp_bad = compute_stats(&bad[..], &cfg, &Limits::default().with_threads(1)).unwrap_err();
    for threads in [2usize, 4, 8] {
        let act_bad =
            compute_stats(&bad[..], &cfg, &Limits::default().with_threads(threads)).unwrap_err();
        assert_eq!(act_bad.to_string(), exp_bad.to_string());
    }

    // Multi-batch FASTQ: exact max_records boundary, TooManyRecords, and SeqIo error precedence.
    let fq_input = make_multi_batch_seq_input(Format::Fastq, 700_000);
    let fq_cfg = Config::new(Format::Fastq);
    let fq_full =
        compute_stats(&fq_input[..], &fq_cfg, &Limits::default().with_threads(1)).unwrap();
    let fq_total = fq_full.record_count as usize;
    assert!(fq_total > 100);

    let fq_lim_ok = Limits::new(1024 * 1024, fq_total);
    for threads in [2usize, 4, 8] {
        let act = compute_stats(&fq_input[..], &fq_cfg, &fq_lim_ok.with_threads(threads)).unwrap();
        assert_eq!(act, fq_full);
    }

    let fq_lim_fail = Limits::new(1024 * 1024, fq_total - 1);
    let fq_exp_err =
        compute_stats(&fq_input[..], &fq_cfg, &fq_lim_fail.with_threads(1)).unwrap_err();
    assert!(matches!(fq_exp_err, Error::TooManyRecords { limit } if limit == fq_total - 1));
    for threads in [2usize, 4, 8] {
        let act_err =
            compute_stats(&fq_input[..], &fq_cfg, &fq_lim_fail.with_threads(threads)).unwrap_err();
        assert_eq!(act_err.to_string(), fq_exp_err.to_string());
    }

    // When record `max_records` itself has a SeqIo parse error, SeqIo wins over TooManyRecords
    // across all thread counts (matching single-threaded `read_record` before `acc.push`).
    let mut fq_bad_at_limit = fq_input.clone();
    fq_bad_at_limit.extend_from_slice(b"@bad_at_limit\nA C\n+\nIII\n");
    let lim_at_bad = Limits::new(1024 * 1024, fq_total);
    let exp_seq_wins =
        compute_stats(&fq_bad_at_limit[..], &fq_cfg, &lim_at_bad.with_threads(1)).unwrap_err();
    assert!(matches!(exp_seq_wins, Error::SeqIo(_)));
    for threads in [2usize, 4, 8] {
        let act_seq_wins = compute_stats(
            &fq_bad_at_limit[..],
            &fq_cfg,
            &lim_at_bad.with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act_seq_wins.to_string(), exp_seq_wins.to_string());
    }
}

/// Goal 4 / #146 regression guard: exercises >= 10 MiB linear-memory allocation and
/// processing under both native and `wasm32-wasip1` (`scripts/wasi-runner.mjs`).
#[test]
fn streams_over_10mib_fastq_without_memory_grow_regression() {
    let record = b"@read_10mib_regression\nACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGT\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n";
    let record_count = 50_000usize; // 50,000 * 227 B = 11,350,000 B (~10.82 MiB > 10 MiB)
    let mut payload = Vec::with_capacity(record.len() * record_count);
    for _ in 0..record_count {
        payload.extend_from_slice(record);
    }
    assert!(payload.len() > 10 * 1024 * 1024);

    let cfg = Config {
        format: Format::Fastq,
    };
    let stats = compute_stats(&payload[..], &cfg, &Limits::new(1024 * 1024, 100_000)).unwrap();
    assert_eq!(stats.record_count, record_count as u64);
    assert_eq!(stats.total_bases, (record_count * 100) as u64);
    assert_eq!(stats.called_bases, (record_count * 100) as u64);
    assert_eq!(stats.gc_bases, (record_count * 50) as u64);
    assert_eq!(stats.n50, Some(100));
}
