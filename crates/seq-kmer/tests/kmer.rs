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
