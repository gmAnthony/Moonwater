//! Conformance, invariant, discrete coordinate-set oracle, and edge-case tests
//! for `moonwater.bed-complement` v0.1.0.

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;

use moonwater_bed_complement::{
    complement_intervals, parse_config, ChromMismatchPolicy, ChromOrder, Config, Error, Limits,
};
use moonwater_bedio::{ErrorKind as BedIoErrorKind, GenomeErrorKind};

fn run_complement(intervals: &[u8], genome: &[u8], config: Config) -> Vec<u8> {
    let mut out = Vec::new();
    let r1 =
        complement_intervals(intervals, genome, &mut out, &config, &Limits::default()).unwrap();
    let mut out_chunked = Vec::new();
    let r2 = complement_intervals(
        BufReader::with_capacity(1, intervals),
        BufReader::with_capacity(1, genome),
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
fn hand_derived_genome_and_lexicographic_order_with_overlaps_and_full_coverage() {
    let genome = b"# non-lexicographic genome\n\
                   chr2\t100\n\
                   chr1\t50\n\
                   chr4\t20\n\
                   chr3\t30\n";
    let intervals = b"# unsorted BED4+ with book-ended & duplicates\n\
                      track name=demo\n\
                      chr1\t15\t25\tfeat_b\n\
                      chr1\t10\t20\tfeat_a\n\
                      chr1\t25\t30\tbook_ended\n\
                      chr1\t10\t20\tdup\n\
                      chr2\t0\t40\tleft\n\
                      chr2\t60\t100\tright\n\
                      chr4\t0\t10\tcov_a\n\
                      chr4\t10\t20\tcov_b\n";

    let out_genome = run_complement(
        intervals,
        genome,
        Config::new(ChromOrder::Genome, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_genome).unwrap(),
        "chr2\t40\t60\nchr1\t0\t10\nchr1\t30\t50\nchr3\t0\t30\n"
    );

    let out_lex = run_complement(
        intervals,
        genome,
        Config::new(ChromOrder::Lexicographic, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_lex).unwrap(),
        "chr1\t0\t10\nchr1\t30\t50\nchr2\t40\t60\nchr3\t0\t30\n"
    );

    // Involution law: complement(complement(A, G), G) == canonical merge(A)
    let double_comp = run_complement(
        &out_genome,
        genome,
        Config::new(ChromOrder::Lexicographic, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&double_comp).unwrap(),
        "chr1\t10\t30\nchr2\t0\t40\nchr2\t60\t100\nchr4\t0\t20\n"
    );
}

#[test]
fn empty_intervals_emits_full_chromosomes_and_fai_genome_works() {
    // 5-column SAMtools .fa.fai format with CRLF
    let fai = b"chrB\t25\t0\t60\t61\r\nchrA\t10\t30\t60\t61\r\n";
    let empty_bed = b"# header only\ntrack name=empty\n";

    let out_genome = run_complement(
        empty_bed,
        fai,
        Config::new(ChromOrder::Genome, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_genome).unwrap(),
        "chrB\t0\t25\nchrA\t0\t10\n"
    );

    let out_lex = run_complement(
        empty_bed,
        fai,
        Config::new(ChromOrder::Lexicographic, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_lex).unwrap(),
        "chrA\t0\t10\nchrB\t0\t25\n"
    );
}

#[test]
fn full_genome_coverage_emits_zero_bytes() {
    let genome = b"chr1\t10\nchr2\t20\n";
    let intervals = b"chr1\t0\t10\nchr2\t0\t12\nchr2\t12\t20\n";
    let mut out = Vec::new();
    let report = complement_intervals(
        intervals.as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert!(out.is_empty());
    assert_eq!(report.emitted_records, 0);
    assert_eq!(report.emitted_bases, 0);
}

#[test]
fn guardrails_reject_naming_mismatch_unknown_chrom_and_oob_with_zero_output() {
    let genome = b"chr1\t50\nchrM\t100\n";

    // 1. Silent naming mismatch (1 vs chr1, MT vs chrM) -> ChromNamingMismatch
    let mut out = Vec::new();
    let err = complement_intervals(
        b"MT\t5\t10\n1\t0\t5\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::new(ChromOrder::Genome, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    match err {
        Error::ChromNamingMismatch {
            intervals_chrom,
            genome_chrom,
        } => {
            assert_eq!(intervals_chrom, "1");
            assert_eq!(genome_chrom, "chr1");
        }
        other => panic!("expected ChromNamingMismatch, got {other:?}"),
    }

    // Under Ignore policy, the same input fails with UnknownChrom (line 1, record 0)
    let err = complement_intervals(
        b"MT\t5\t10\n1\t0\t5\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::new(ChromOrder::Genome, ChromMismatchPolicy::Ignore),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    match err {
        Error::UnknownChrom {
            chrom,
            line,
            record,
        } => {
            assert_eq!(chrom, "MT");
            assert_eq!(line, 1);
            assert_eq!(record, 0);
        }
        other => panic!("expected UnknownChrom, got {other:?}"),
    }

    // 2. Mixed valid + unknown contig -> UnknownChrom (not ChromNamingMismatch)
    let err = complement_intervals(
        b"chr1\t0\t10\nchr99\t0\t5\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(
        err,
        Error::UnknownChrom {
            line: 2,
            record: 1,
            ..
        }
    ));

    // 3. Out-of-bounds coordinate (end > chrom_size)
    let err = complement_intervals(
        b"chr1\t10\t51\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(
        err,
        Error::CoordinateOutOfBounds {
            end: 51,
            chrom_size: 50,
            line: 1,
            record: 0,
            ..
        }
    ));
}

#[test]
fn rejects_malformed_genome_compressed_inputs_limits_and_bad_configs() {
    let mut out = Vec::new();

    // Empty genome
    let err = complement_intervals(
        b"".as_slice(),
        b"# comments only\n".as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Genome(ref g) if g.kind() == GenomeErrorKind::EmptyGenome
    ));

    // Duplicate chrom in genome
    let err = complement_intervals(
        b"".as_slice(),
        b"chr1\t50\nchr1\t60\n".as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Genome(ref g) if g.kind() == GenomeErrorKind::DuplicateChrom
    ));

    // Compressed intervals
    let err = complement_intervals(
        &[0x1f, 0x8b, 0x08, 0x00][..],
        b"chr1\t50\n".as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::BedIo { port: "intervals", ref source } if source.kind() == BedIoErrorKind::CompressedInput
    ));

    // Limits exceeded
    let err = complement_intervals(
        b"chr1\t0\t5\nchr1\t10\t20\n".as_slice(),
        b"chr1\t50\n".as_slice(),
        &mut out,
        &Config::default(),
        &Limits::new(1024, 1),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Config parsing
    assert_eq!(parse_config(b"{}").unwrap(), Config::default());
    assert_eq!(
        parse_config(br#"{"chromOrder":"lexicographic","chromMismatchPolicy":"ignore"}"#).unwrap(),
        Config::new(ChromOrder::Lexicographic, ChromMismatchPolicy::Ignore)
    );
    assert!(parse_config(br#"{"chromOrder":"unknown"}"#).is_err());
    assert!(parse_config(br#"{"extra":1}"#).is_err());
    assert!(parse_config(br#"{"chromOrder":"genome","chromOrder":"genome"}"#).is_err());
    assert!(parse_config(b"{} trailing").is_err());
}

#[test]
fn randomized_exact_coordinate_set_oracle_and_permutation_invariance() {
    let mut seed: u64 = 0x5EED_C0DE_1234_5678;
    let mut next_u64 = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };

    let chroms = [
        ("chrZ", 40u64),
        ("chrA", 35u64),
        ("chrM", 25u64),
        ("chr2", 30u64),
    ];
    let mut genome_bytes = Vec::new();
    for (c, len) in chroms {
        genome_bytes.extend_from_slice(format!("{c}\t{len}\n").as_bytes());
    }

    for _trial in 0..40 {
        let mut rows: Vec<(String, u64, u64)> = Vec::new();
        let mut covered: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
        for &(c, _) in &chroms {
            covered.insert(c, BTreeSet::new());
        }

        let n = (next_u64() % 25) as usize;
        for _ in 0..n {
            let (c, len) = chroms[(next_u64() as usize) % chroms.len()];
            let a = next_u64() % len;
            let b = next_u64() % (len + 1);
            let (s, e) = if a < b {
                (a, b)
            } else if b < a {
                (b, a)
            } else if a < len {
                (a, a + 1)
            } else {
                (a - 1, a)
            };
            rows.push((c.to_string(), s, e));
            for x in s..e {
                covered.get_mut(c).unwrap().insert(x);
            }
        }

        let mut bed_fwd = Vec::new();
        for (c, s, e) in &rows {
            bed_fwd.extend_from_slice(format!("{c}\t{s}\t{e}\n").as_bytes());
        }
        let mut bed_rev = Vec::new();
        for (c, s, e) in rows.iter().rev() {
            bed_rev.extend_from_slice(format!("{c}\t{s}\t{e}\n").as_bytes());
        }

        // Build exact discrete coordinate-set oracle in genome order.
        let mut expected = Vec::new();
        for &(c, len) in &chroms {
            let cov = &covered[c];
            let mut x = 0u64;
            while x < len {
                if cov.contains(&x) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < len && !cov.contains(&x) {
                    x += 1;
                }
                expected.extend_from_slice(format!("{c}\t{start}\t{x}\n").as_bytes());
            }
        }

        let got_fwd = run_complement(
            &bed_fwd,
            &genome_bytes,
            Config::new(ChromOrder::Genome, ChromMismatchPolicy::Reject),
        );
        let got_rev = run_complement(
            &bed_rev,
            &genome_bytes,
            Config::new(ChromOrder::Genome, ChromMismatchPolicy::Reject),
        );
        assert_eq!(got_fwd, expected);
        assert_eq!(got_rev, expected);
    }
}
