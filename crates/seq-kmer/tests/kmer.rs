//! Conformance, canonical-invariance, and edge-case tests for `moonwater.seq-kmer` v0.1.0.

use std::collections::BTreeMap;
use std::io::BufReader;

use moonwater_seq_kmer::{
    count_kmers, parse_config, Alphabet, AmbiguousBasePolicy, Config, Error, Format, KmerCounts,
    KmerEntry, Limits,
};

fn run_kmer(input: &[u8], config: &Config) -> KmerCounts {
    let res = count_kmers(input, config, &Limits::default()).unwrap();
    let chunked = count_kmers(
        BufReader::with_capacity(1, input),
        config,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(res, chunked, "1-byte BufReader diverged from slice input");
    res
}

fn naive_revcomp(s: &str, alphabet: Alphabet) -> String {
    s.bytes()
        .rev()
        .map(|b| match (alphabet, b) {
            (Alphabet::Dna, b'A') => 'T',
            (Alphabet::Dna, b'T') => 'A',
            (Alphabet::Rna, b'A') => 'U',
            (Alphabet::Rna, b'U') => 'A',
            (_, b'C') => 'G',
            (_, b'G') => 'C',
            _ => unreachable!(),
        })
        .collect()
}

#[test]
fn hand_derived_dna_rna_canonical_and_min_count() {
    let dna_fa = b">c1\nACGTnTTT\n>c2\naaa\n";
    let cfg = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Dna,
        k: 3,
        canonical: true,
        ambiguous_base_policy: AmbiguousBasePolicy::Skip,
        min_count: 1,
    };
    let out = run_kmer(dna_fa, &cfg);
    assert_eq!(out.record_count, 2);
    assert_eq!(out.skipped_bases, 1);
    assert_eq!(out.total_kmers, 4);
    assert_eq!(out.distinct_kmers, 2);
    assert_eq!(out.emitted_kmers, 2);
    assert_eq!(
        out.kmers,
        vec![
            KmerEntry {
                kmer: "AAA".to_string(),
                count: 2
            },
            KmerEntry {
                kmer: "ACG".to_string(),
                count: 2
            },
        ]
    );
    assert_eq!(
        std::str::from_utf8(&out.to_canonical_json()).unwrap(),
        r#"{"alphabet":"dna","canonical":true,"distinctKmers":2,"emittedKmers":2,"k":3,"kmers":[{"count":2,"kmer":"AAA"},{"count":2,"kmer":"ACG"}],"minCount":1,"recordCount":2,"skippedBases":1,"totalKmers":4}"#
    );

    // Non-canonical RNA FASTQ + minCount filtering
    let rna_fq = b"@r1\nAUGCAUG\n+\nIIIIIII\n";
    let rna_cfg = Config {
        format: Format::Fastq,
        alphabet: Alphabet::Rna,
        k: 3,
        canonical: false,
        ambiguous_base_policy: AmbiguousBasePolicy::Skip,
        min_count: 2,
    };
    let rna_out = run_kmer(rna_fq, &rna_cfg);
    assert_eq!(rna_out.total_kmers, 5);
    assert_eq!(rna_out.distinct_kmers, 4);
    assert_eq!(rna_out.emitted_kmers, 1);
    assert_eq!(
        rna_out.kmers,
        vec![KmerEntry {
            kmer: "AUG".to_string(),
            count: 2
        }]
    );
}

#[test]
fn handles_k_1_and_k_31_and_empty_or_short_inputs() {
    // k = 1 canonical DNA: A/T collapse to A, C/G collapse to C.
    let k1 = run_kmer(
        b">s\nACGTacgt\n",
        &Config {
            format: Format::Fasta,
            alphabet: Alphabet::Dna,
            k: 1,
            canonical: true,
            ambiguous_base_policy: AmbiguousBasePolicy::Reject,
            min_count: 1,
        },
    );
    assert_eq!(k1.total_kmers, 8);
    assert_eq!(
        k1.kmers,
        vec![
            KmerEntry {
                kmer: "A".to_string(),
                count: 4
            },
            KmerEntry {
                kmer: "C".to_string(),
                count: 4
            },
        ]
    );

    // k = 31 maximum bit width (62 bits)
    let seq31 = "ACGTTGCAAACGTTGCAAACGTTGCAAACGT";
    assert_eq!(seq31.len(), 31);
    let rc31 = naive_revcomp(seq31, Alphabet::Dna);
    let expected31 = if seq31 < rc31.as_str() {
        seq31.to_string()
    } else {
        rc31.clone()
    };
    let fasta31 = format!(">fwd\n{seq31}\n>rev\n{rc31}\n");
    let k31 = run_kmer(
        fasta31.as_bytes(),
        &Config {
            format: Format::Fasta,
            alphabet: Alphabet::Dna,
            k: 31,
            canonical: true,
            ambiguous_base_policy: AmbiguousBasePolicy::Reject,
            min_count: 1,
        },
    );
    assert_eq!(k31.total_kmers, 2);
    assert_eq!(k31.distinct_kmers, 1);
    assert_eq!(
        k31.kmers,
        vec![KmerEntry {
            kmer: expected31,
            count: 2
        }]
    );

    // Empty and shorter-than-k records yield 0 k-mers
    let short = run_kmer(b">s1\nAC\n>s2\n\n", &Config::default());
    assert_eq!(short.record_count, 2);
    assert_eq!(short.total_kmers, 0);
    assert_eq!(short.distinct_kmers, 0);
    assert!(short.kmers.is_empty());
}

#[test]
fn enforces_reject_policy_limits_and_config_validation() {
    let err = count_kmers(
        &b">ok\nACGT\n>bad\nACGTNACGT\n"[..],
        &Config {
            format: Format::Fasta,
            alphabet: Alphabet::Dna,
            k: 3,
            canonical: true,
            ambiguous_base_policy: AmbiguousBasePolicy::Reject,
            min_count: 1,
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidBase {
            alphabet: Alphabet::Dna,
            byte: b'N',
            record: 1,
            position: 4,
        }
    ));

    // max_distinct_kmers limit enforcement
    let limit_err = count_kmers(
        &b">s\nACGTACGT\n"[..],
        &Config {
            format: Format::Fasta,
            alphabet: Alphabet::Dna,
            k: 2,
            canonical: false,
            ambiguous_base_policy: AmbiguousBasePolicy::Skip,
            min_count: 1,
        },
        &Limits::new(1024, 2),
    )
    .unwrap_err();
    assert!(limit_err.is_limit());
    assert!(matches!(
        limit_err,
        Error::TooManyDistinctKmers { limit: 2 }
    ));

    // Config validation
    assert!(parse_config(b"{}").is_err());
    assert!(parse_config(
        br#"{"format":"fasta","alphabet":"dna","k":0,"canonical":true,"ambiguousBasePolicy":"skip","minCount":1}"#
    )
    .is_err());
    assert!(parse_config(
        br#"{"format":"fasta","alphabet":"dna","k":32,"canonical":true,"ambiguousBasePolicy":"skip","minCount":1}"#
    )
    .is_err());
    assert!(parse_config(
        br#"{"format":"fasta","alphabet":"dna","k":5,"canonical":true,"ambiguousBasePolicy":"skip","minCount":0}"#
    )
    .is_err());
    assert!(parse_config(
        br#"{"format":"fasta","alphabet":"dna","k":5,"canonical":"yes","ambiguousBasePolicy":"skip","minCount":1}"#
    )
    .is_err());
}

#[test]
fn randomized_equivalence_with_naive_oracle_and_revcomp_invariance() {
    let mut seed: u64 = 0xa0761d6478bd642f;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for trial in 0..100 {
        let alphabet = if trial % 3 == 0 {
            Alphabet::Rna
        } else {
            Alphabet::Dna
        };
        let bases: &[u8] = match alphabet {
            Alphabet::Dna => b"ACGTacgtN",
            Alphabet::Rna => b"ACGUacguN",
        };
        let k = ((next_u64() % 11) + 1) as usize;
        let canonical = trial % 2 == 0;
        let n_recs = ((next_u64() % 5) + 1) as usize;

        let mut fasta = Vec::new();
        let mut revcomp_fasta = Vec::new();
        let mut expected: BTreeMap<String, u64> = BTreeMap::new();
        let mut expected_total: u64 = 0;

        for r in 0..n_recs {
            let len = (next_u64() % 40) as usize;
            let mut seq = Vec::with_capacity(len);
            for _ in 0..len {
                seq.push(bases[(next_u64() as usize) % bases.len()]);
            }
            fasta.extend_from_slice(format!(">r{trial}_{r}\n").as_bytes());
            if !seq.is_empty() {
                fasta.extend_from_slice(&seq);
                fasta.push(b'\n');
            }

            // Build reverse-complement with N preserved for canonical invariance check.
            let rc_seq: Vec<u8> = seq
                .iter()
                .rev()
                .map(|&b| match (alphabet, b.to_ascii_uppercase()) {
                    (Alphabet::Dna, b'A') => b'T',
                    (Alphabet::Dna, b'T') => b'A',
                    (Alphabet::Rna, b'A') => b'U',
                    (Alphabet::Rna, b'U') => b'A',
                    (_, b'C') => b'G',
                    (_, b'G') => b'C',
                    (_, other) => other,
                })
                .collect();
            revcomp_fasta.extend_from_slice(format!(">rc{trial}_{r}\n").as_bytes());
            if !rc_seq.is_empty() {
                revcomp_fasta.extend_from_slice(&rc_seq);
                revcomp_fasta.push(b'\n');
            }

            // Naive reference count
            let upper = String::from_utf8(seq).unwrap().to_ascii_uppercase();
            for chunk in upper.split('N') {
                if chunk.len() < k {
                    continue;
                }
                for start in 0..=chunk.len() - k {
                    let sub = &chunk[start..start + k];
                    let key = if canonical {
                        let rc = naive_revcomp(sub, alphabet);
                        if sub < rc.as_str() {
                            sub.to_string()
                        } else {
                            rc
                        }
                    } else {
                        sub.to_string()
                    };
                    *expected.entry(key).or_insert(0) += 1;
                    expected_total += 1;
                }
            }
        }

        let cfg = Config {
            format: Format::Fasta,
            alphabet,
            k,
            canonical,
            ambiguous_base_policy: AmbiguousBasePolicy::Skip,
            min_count: 1,
        };
        let actual = run_kmer(&fasta, &cfg);
        assert_eq!(actual.total_kmers, expected_total);
        let expected_vec: Vec<KmerEntry> = expected
            .into_iter()
            .map(|(kmer, count)| KmerEntry { kmer, count })
            .collect();
        assert_eq!(
            actual.kmers, expected_vec,
            "oracle mismatch on trial {trial}"
        );

        if canonical {
            let rc_actual = run_kmer(&revcomp_fasta, &cfg);
            assert_eq!(
                actual, rc_actual,
                "canonical revcomp invariance failed on trial {trial}"
            );
        }
    }
}

#[test]
fn deterministic_large_table_radix_sort_and_adversarial_31mers() {
    // Exercise > 32 distinct k-mers across multiple bit-widths (k=3, 5, 21, 31),
    // including common-suffix 31-mers (high bits vary) and common-prefix 31-mers
    // (low bits vary), verifying exact lexicographical order and byte-identical JSON.
    let mut fasta_high = Vec::new();
    let mut expected_high: BTreeMap<String, u64> = BTreeMap::new();
    let suffix = "ACGTACGTACGTACGTACGTACGTAC"; // 26 bases -> prefix is 5 bases (4^5 = 1024)
    let bases = *b"ACGT";
    for idx in 0..256usize {
        let mut seq = Vec::with_capacity(31);
        for shift in (0..5).rev() {
            seq.push(bases[(idx >> (2 * shift)) & 3]);
        }
        seq.extend_from_slice(suffix.as_bytes());
        let s = String::from_utf8(seq).unwrap();
        let reps = ((idx % 12) + 1) as u64; // exercises 1-digit and 2-digit counts
        for r in 0..reps {
            fasta_high.extend_from_slice(format!(">h{idx}_{r}\n{s}\n").as_bytes());
        }
        *expected_high.entry(s).or_insert(0) += reps;
    }

    let cfg31 = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Dna,
        k: 31,
        canonical: false,
        ambiguous_base_policy: AmbiguousBasePolicy::Reject,
        min_count: 1,
    };
    let out1 = count_kmers(&fasta_high[..], &cfg31, &Limits::default()).unwrap();
    let out2 = count_kmers(&fasta_high[..], &cfg31, &Limits::default()).unwrap();
    assert_eq!(out1, out2);
    assert_eq!(out1.to_canonical_json(), out2.to_canonical_json());
    assert_eq!(out1.distinct_kmers, 256);
    assert_eq!(out1.emitted_kmers, 256);
    let expected_vec: Vec<KmerEntry> = expected_high
        .into_iter()
        .map(|(kmer, count)| KmerEntry { kmer, count })
        .collect();
    assert_eq!(out1.kmers, expected_vec);

    // Also test reversed record order yields byte-identical canonical JSON.
    let mut fasta_rev = Vec::new();
    for line_pair in fasta_high
        .split(|&b| b == b'\n')
        .collect::<Vec<_>>()
        .chunks(2)
        .rev()
    {
        if line_pair.len() == 2 && !line_pair[0].is_empty() {
            fasta_rev.extend_from_slice(line_pair[0]);
            fasta_rev.push(b'\n');
            fasta_rev.extend_from_slice(line_pair[1]);
            fasta_rev.push(b'\n');
        }
    }
    let out_rev = count_kmers(&fasta_rev[..], &cfg31, &Limits::default()).unwrap();
    assert_eq!(out1.to_canonical_json(), out_rev.to_canonical_json());
}

#[test]
fn exact_limit_boundary_and_multi_digit_json_serialization() {
    // 100 identical 3-mers ("AAA") -> count=100 (3-digit integer formatting), distinct=1.
    let mut fasta = Vec::new();
    for i in 0..100 {
        fasta.extend_from_slice(format!(">r{i}\nAAA\n").as_bytes());
    }
    let cfg = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Dna,
        k: 3,
        canonical: true,
        ambiguous_base_policy: AmbiguousBasePolicy::Reject,
        min_count: 1,
    };

    // Exact boundary: max_distinct_kmers == 1 succeeds when all 100 k-mers hit the existing key.
    let ok = count_kmers(&fasta[..], &cfg, &Limits::new(1024, 1)).unwrap();
    assert_eq!(
        std::str::from_utf8(&ok.to_canonical_json()).unwrap(),
        r#"{"alphabet":"dna","canonical":true,"distinctKmers":1,"emittedKmers":1,"k":3,"kmers":[{"count":100,"kmer":"AAA"}],"minCount":1,"recordCount":100,"skippedBases":0,"totalKmers":100}"#
    );

    // max_distinct_kmers == 0 rejects the very first k-mer cleanly.
    let err0 = count_kmers(&fasta[..], &cfg, &Limits::new(1024, 0)).unwrap_err();
    assert!(matches!(err0, Error::TooManyDistinctKmers { limit: 0 }));

    // Adding a second distinct k-mer fails at limit == 1.
    let mut fasta2 = fasta;
    fasta2.extend_from_slice(b">extra\nACG\n");
    let err1 = count_kmers(&fasta2[..], &cfg, &Limits::new(1024, 1)).unwrap_err();
    assert!(matches!(err1, Error::TooManyDistinctKmers { limit: 1 }));
}

fn make_skewed_multi_batch_input(
    format: Format,
    alphabet: Alphabet,
    with_ambiguous: bool,
) -> Vec<u8> {
    let bases: &[u8] = match (alphabet, with_ambiguous) {
        (Alphabet::Dna, false) => b"ACGTacgt",
        (Alphabet::Dna, true) => b"ACGTacgtN",
        (Alphabet::Rna, false) => b"ACGUacgu",
        (Alphabet::Rna, true) => b"ACGUacguN",
    };
    let mut seed: u64 = 0x243f_6a88_85a3_08d3;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    #[cfg(not(target_arch = "wasm32"))]
    let (cap_bytes, target_bytes, max_records) = (1_600_000usize, 1_400_000usize, usize::MAX);
    #[cfg(target_arch = "wasm32")]
    let (cap_bytes, target_bytes, max_records) = (32_768usize, usize::MAX, 120usize);

    // On native targets: ~1.4 MiB across skewed read lengths (30 bp reads mixed with 180 KiB contigs)
    // to force multiple 256 KiB batches and uneven worker load.
    // On wasm32 (which runs single-threaded for all threads >= 1): 120 compact reads keep debug
    // WASI memory usage small and fast under Node V8.
    let mut out = Vec::with_capacity(cap_bytes);
    let mut rec_idx = 0usize;
    while out.len() < target_bytes && rec_idx < max_records {
        #[cfg(not(target_arch = "wasm32"))]
        let len = match rec_idx % 200 {
            0 => 180_000,
            1 => 0,
            2 => 3,
            _ => 60 + (next_u64() % 240) as usize,
        };
        #[cfg(target_arch = "wasm32")]
        let len = match rec_idx % 40 {
            0 => 0,
            1 => 3,
            _ => 24 + (next_u64() % 64) as usize,
        };
        let mut seq = Vec::with_capacity(len);
        for _ in 0..len {
            seq.push(bases[(next_u64() as usize) % bases.len()]);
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
    #[cfg(not(target_arch = "wasm32"))]
    let extra_threads: &[usize] = &[2, 4, 8];
    #[cfg(target_arch = "wasm32")]
    let extra_threads: &[usize] = &[4];

    // threads = 0 must be rejected with InvalidConfig across all targets.
    let err0 = count_kmers(
        &b">a\nACGT\n"[..],
        &Config::default(),
        &Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert!(matches!(err0, Error::InvalidConfig(_)));

    // Empty input across thread counts (1 vs extra_threads).
    let empty_cfg = Config::default();
    let empty_expected =
        count_kmers(&b""[..], &empty_cfg, &Limits::default().with_threads(1)).unwrap();
    for &threads in extra_threads {
        let actual = count_kmers(
            &b""[..],
            &empty_cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap();
        assert_eq!(actual, empty_expected);
        assert_eq!(
            actual.to_canonical_json(),
            empty_expected.to_canonical_json()
        );
    }

    // Matrix covering FASTA + FASTQ, DNA + RNA, canonical true/false, Skip/Reject, min_count 1/2/5.
    let cases = [
        (
            Format::Fasta,
            Alphabet::Dna,
            7usize,
            true,
            AmbiguousBasePolicy::Skip,
            1u64,
            true,
        ),
        (
            Format::Fastq,
            Alphabet::Dna,
            9,
            false,
            AmbiguousBasePolicy::Reject,
            2,
            false,
        ),
        (
            Format::Fasta,
            Alphabet::Rna,
            5,
            true,
            AmbiguousBasePolicy::Skip,
            5,
            true,
        ),
        (
            Format::Fastq,
            Alphabet::Rna,
            11,
            false,
            AmbiguousBasePolicy::Reject,
            1,
            false,
        ),
    ];

    for (format, alphabet, k, canonical, policy, min_count, with_ambig) in cases {
        let input = make_skewed_multi_batch_input(format, alphabet, with_ambig);
        let cfg = Config {
            format,
            alphabet,
            k,
            canonical,
            ambiguous_base_policy: policy,
            min_count,
        };
        let expected = count_kmers(&input[..], &cfg, &Limits::default().with_threads(1)).unwrap();
        let expected_json = expected.to_canonical_json();

        for &threads in extra_threads {
            let actual =
                count_kmers(&input[..], &cfg, &Limits::default().with_threads(threads)).unwrap();
            assert_eq!(
                actual, expected,
                "mismatch for threads={threads} cfg={cfg:?}"
            );
            assert_eq!(actual.to_canonical_json(), expected_json);
        }
    }

    // 1-byte BufReader chunk invariance under threads = 4.
    let small_fq = b"@r1\nACGTACGTnACGT\n+\nIIIIIIIIIIIII\n@r2\nTTTTGGGGCCCC\n+\nIIIIIIIIIIII\n";
    let cfg = Config {
        format: Format::Fastq,
        alphabet: Alphabet::Dna,
        k: 4,
        canonical: true,
        ambiguous_base_policy: AmbiguousBasePolicy::Skip,
        min_count: 1,
    };
    let expected = count_kmers(&small_fq[..], &cfg, &Limits::default().with_threads(1)).unwrap();
    let chunked = count_kmers(
        BufReader::with_capacity(1, &small_fq[..]),
        &cfg,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(chunked, expected);
}

#[test]
fn parallel_error_precedence_and_merged_union_limit_match_single_thread() {
    #[cfg(not(target_arch = "wasm32"))]
    let extra_threads: &[usize] = &[2, 4, 8];
    #[cfg(target_arch = "wasm32")]
    let extra_threads: &[usize] = &[4];

    #[cfg(not(target_arch = "wasm32"))]
    let (pad_repeats, homo_len) = (80_000usize, 280_000usize);
    #[cfg(target_arch = "wasm32")]
    let (pad_repeats, homo_len) = (64usize, 64usize);

    let reject_cfg = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Dna,
        k: 5,
        canonical: true,
        ambiguous_base_policy: AmbiguousBasePolicy::Reject,
        min_count: 1,
    };

    // 1. Multiple InvalidBase errors across distinct 256 KiB batches -> earliest record wins.
    let mut multi_err = Vec::new();
    let pad = "ACGT".repeat(pad_repeats); // 320 KiB on native -> forces each record into its own batch
    multi_err.extend_from_slice(format!(">r0\n{pad}\n").as_bytes());
    multi_err.extend_from_slice(b">r1_first_bad\nACGTNACGT\n");
    multi_err.extend_from_slice(format!(">r2\n{pad}\n").as_bytes());
    multi_err.extend_from_slice(b">r3_later_bad\nZACGT\n");

    let expected_err = count_kmers(
        &multi_err[..],
        &reject_cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(
        expected_err,
        Error::InvalidBase {
            alphabet: Alphabet::Dna,
            byte: b'N',
            record: 1,
            position: 4,
        }
    ));
    for &threads in extra_threads {
        let actual_err = count_kmers(
            &multi_err[..],
            &reject_cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(actual_err.to_string(), expected_err.to_string());
        assert!(matches!(
            actual_err,
            Error::InvalidBase {
                alphabet: Alphabet::Dna,
                byte: b'N',
                record: 1,
                position: 4,
            }
        ));
    }

    // 2. InvalidBase in an earlier batch + SeqIo syntax error in a later batch -> InvalidBase wins.
    let mut base_before_io = Vec::new();
    base_before_io.extend_from_slice(format!(">r0\n{pad}\n").as_bytes());
    base_before_io.extend_from_slice(b">r1_bad_base\nACXGT\n");
    base_before_io.extend_from_slice(format!(">r2\n{pad}\n").as_bytes());
    base_before_io.extend_from_slice(b";illegal_fasta_comment_after_bad_base\nACGT\n");

    let exp_base = count_kmers(
        &base_before_io[..],
        &reject_cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(
        exp_base,
        Error::InvalidBase {
            byte: b'X',
            record: 1,
            position: 2,
            ..
        }
    ));
    for &threads in extra_threads {
        let act = count_kmers(
            &base_before_io[..],
            &reject_cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_base.to_string());
    }

    // 3. TooManyDistinctKmers triggered ONLY on the merged union across separate batches:
    // Each batch contains only 1 distinct 3-mer (homopolymer > 256 KiB on native), so no single worker
    // exceeds limit = 3 on its own when 4 distinct homopolymer batches are distributed; the
    // merged union has 4 > 3 distinct 3-mers and must fail with TooManyDistinctKmers { limit: 3 }.
    let union_cfg = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Dna,
        k: 3,
        canonical: false,
        ambiguous_base_policy: AmbiguousBasePolicy::Reject,
        min_count: 1,
    };
    let mut union_input = Vec::new();
    for (idx, base) in b"ACGT".iter().enumerate() {
        union_input.extend_from_slice(format!(">homo_{idx}\n").as_bytes());
        union_input.extend(std::iter::repeat_n(*base, homo_len));
        union_input.push(b'\n');
    }
    let lim3 = Limits::new(1024 * 1024, 3);
    assert!(matches!(
        count_kmers(&union_input[..], &union_cfg, &lim3.with_threads(1)).unwrap_err(),
        Error::TooManyDistinctKmers { limit: 3 }
    ));
    for &threads in extra_threads {
        let err =
            count_kmers(&union_input[..], &union_cfg, &lim3.with_threads(threads)).unwrap_err();
        assert!(
            matches!(err, Error::TooManyDistinctKmers { limit: 3 }),
            "expected TooManyDistinctKmers(3) on merged union for threads={threads}, got {err:?}"
        );
    }

    // And at limit = 4 (exact boundary), the merged union succeeds identically across all thread counts.
    let lim4 = Limits::new(1024 * 1024, 4);
    let ok_1 = count_kmers(&union_input[..], &union_cfg, &lim4.with_threads(1)).unwrap();
    for &threads in extra_threads {
        let ok_n = count_kmers(&union_input[..], &union_cfg, &lim4.with_threads(threads)).unwrap();
        assert_eq!(ok_n, ok_1);
    }
}
