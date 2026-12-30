//! Conformance, edge-case, and randomized invariant tests for `moonwater.vcf-concordance`.

use moonwater_vcf_concordance::{
    compare_vcf, parse_config, ChromMismatchPolicy, Config, Error, Limits, MatchMode, Port,
    VcfConcordanceStream,
};

const TRUTH_VCF: &[u8] = include_bytes!("../fixtures/truth.vcf");
const QUERY_VCF: &[u8] = include_bytes!("../fixtures/query.vcf");
const HEADER_ONLY_VCF: &[u8] = include_bytes!("../fixtures/header-only.vcf");
const SITES_ONLY_VCF: &[u8] = include_bytes!("../fixtures/sites-only.vcf");
const QUERY_MISMATCH_VCF: &[u8] = include_bytes!("../fixtures/query-chrom-mismatch.vcf");

const EXPECTED_EXACT_ALLELE: &[u8] = include_bytes!("../fixtures/expected-exact-allele.json");
const EXPECTED_PASS_ONLY: &[u8] = include_bytes!("../fixtures/expected-pass-only.json");
const EXPECTED_SITE_POS: &[u8] = include_bytes!("../fixtures/expected-site-pos.json");
const EXPECTED_PHASE_SENSITIVE: &[u8] = include_bytes!("../fixtures/expected-phase-sensitive.json");
const EXPECTED_HEADER_ONLY: &[u8] = include_bytes!("../fixtures/expected-header-only.json");

#[test]
fn canonical_fixtures_match_goldens_byte_for_byte() {
    let default_cfg = Config::default();
    let pass_cfg = Config {
        pass_only: true,
        ..Config::default()
    };
    let site_cfg = Config {
        match_mode: MatchMode::SitePos,
        ..Config::default()
    };
    let phase_cfg = Config {
        phase_sensitive: true,
        ..Config::default()
    };

    for &(t, q, cfg, expected) in &[
        (TRUTH_VCF, QUERY_VCF, default_cfg, EXPECTED_EXACT_ALLELE),
        (TRUTH_VCF, QUERY_VCF, pass_cfg, EXPECTED_PASS_ONLY),
        (TRUTH_VCF, QUERY_VCF, site_cfg, EXPECTED_SITE_POS),
        (TRUTH_VCF, QUERY_VCF, phase_cfg, EXPECTED_PHASE_SENSITIVE),
        (
            HEADER_ONLY_VCF,
            HEADER_ONLY_VCF,
            default_cfg,
            EXPECTED_HEADER_ONLY,
        ),
    ] {
        let r_unsorted = compare_vcf(t, q, &cfg, &Limits::default()).unwrap();
        assert_eq!(r_unsorted.to_canonical_json_line(), expected);

        let sorted_cfg = cfg.with_assume_sorted(true);
        let r_sorted = compare_vcf(t, q, &sorted_cfg, &Limits::default()).unwrap();
        assert_eq!(r_sorted.to_canonical_json_line(), expected);

        let mut stream = VcfConcordanceStream::new(sorted_cfg, Limits::default());
        for chunk in t.chunks(13) {
            stream.push_truth(chunk).unwrap();
        }
        stream.end_truth().unwrap();
        for chunk in q.chunks(13) {
            stream.push_query(chunk).unwrap();
        }
        stream.end_query().unwrap();
        assert_eq!(stream.finish().unwrap().to_canonical_json_line(), expected);
    }
}

#[test]
fn sample_index_and_compare_genotypes_false_work() {
    // sampleIndex = 1 (S2 in truth.vcf and query.vcf):
    // Matched keys:
    //   chr1:100 A->G: 1/1 vs 1/1 (concordant)
    //   chr1:200 C->T: 0/1 vs 0/1 (concordant)
    //   chr1:300 AT->A: 0/0 vs 0/0 (concordant)
    //   chr1:400 G->C: 0/1 vs 0/1 (concordant)
    //   chr2:150 A->T: 0/1 vs 0/1 (concordant)
    let s2_cfg = Config {
        sample_index: 1,
        ..Config::default()
    };
    let report = compare_vcf(TRUTH_VCF, QUERY_VCF, &s2_cfg, &Limits::default()).unwrap();
    let gt = report.genotype_stats.unwrap();
    assert_eq!(gt.compared, 5);
    assert_eq!(gt.concordant, 5);
    assert_eq!(gt.discordant, 0);
    assert_eq!(gt.missing, 0);

    // Sites-only VCF is accepted when compareGenotypes == false and emits genotypeStats: null.
    let no_gt_cfg = Config {
        compare_genotypes: false,
        ..Config::default()
    };
    let report_no_gt =
        compare_vcf(TRUTH_VCF, SITES_ONLY_VCF, &no_gt_cfg, &Limits::default()).unwrap();
    assert_eq!(report_no_gt.true_positives, 2);
    assert_eq!(report_no_gt.false_positives, 0);
    assert_eq!(report_no_gt.false_negatives, 5);
    assert!(report_no_gt.genotype_stats.is_none());
    let json = String::from_utf8(report_no_gt.to_canonical_json()).unwrap();
    assert!(json.contains("\"genotypeStats\":null"));
}

#[test]
fn missing_sample_fails_closed_with_exact_port() {
    let err_query = compare_vcf(
        TRUTH_VCF,
        SITES_ONLY_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    match err_query {
        Error::MissingSample {
            port,
            sample_index,
            sample_count,
        } => {
            assert_eq!(port, Port::Query);
            assert_eq!(sample_index, 0);
            assert_eq!(sample_count, 0);
        }
        other => panic!("expected MissingSample on query, got {other:?}"),
    }

    let err_truth = compare_vcf(
        SITES_ONLY_VCF,
        QUERY_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    match err_truth {
        Error::MissingSample {
            port,
            sample_index,
            sample_count,
        } => {
            assert_eq!(port, Port::Truth);
            assert_eq!(sample_index, 0);
            assert_eq!(sample_count, 0);
        }
        other => panic!("expected MissingSample on truth, got {other:?}"),
    }

    // Out-of-bounds sampleIndex on 2-sample VCF
    let cfg_idx2 = Config {
        sample_index: 2,
        ..Config::default()
    };
    let err_oob = compare_vcf(TRUTH_VCF, QUERY_VCF, &cfg_idx2, &Limits::default()).unwrap_err();
    assert!(matches!(
        err_oob,
        Error::MissingSample {
            port: Port::Truth,
            sample_index: 2,
            sample_count: 2
        }
    ));
}

#[test]
fn chrom_mismatch_policy_rejects_and_ignores_explicitly() {
    let err = compare_vcf(
        TRUTH_VCF,
        QUERY_MISMATCH_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    match err {
        Error::ChromNamingMismatch {
            truth_chrom,
            query_chrom,
        } => {
            assert_eq!(truth_chrom, "chr1");
            assert_eq!(query_chrom, "1");
        }
        other => panic!("expected ChromNamingMismatch, got {other:?}"),
    }

    let ignore_cfg = Config {
        chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
        ..Config::default()
    };
    let report = compare_vcf(
        TRUTH_VCF,
        QUERY_MISMATCH_VCF,
        &ignore_cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(report.true_positives, 0);
    assert_eq!(report.false_positives, 2);
    assert_eq!(report.false_negatives, 7);
    assert_eq!(report.by_chrom.len(), 4);
}

#[test]
fn site_pos_genotype_resolves_reordered_multiallelic_bases_and_phase() {
    let truth = b"##fileformat=VCFv4.2\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                  chr1\t10\t.\tA\tG,C\t50\tPASS\t.\tGT\t0|1\n\
                  chr1\t20\t.\ta\tg\t50\tPASS\t.\tDP:GT\t10:0/1\n\
                  chr1\t30\t.\tC\tT\t50\tPASS\t.\tDP\t15\n";
    let query = b"##fileformat=VCFv4.2\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                  chr1\t10\t.\tA\tC,G\t50\tPASS\t.\tGT\t0|2\n\
                  chr1\t20\t.\tA\tG\t50\tPASS\t.\tGT\t0|1\n\
                  chr1\t30\t.\tC\tT\t50\tPASS\t.\tGT\t0/1\n";

    // Unphased site_pos:
    //   chr1:10 -> {A, G} == {A, G} (concordant!)
    //   chr1:20 -> {A, G} == {A, G} (concordant, case-insensitive alleles!)
    //   chr1:30 -> missing GT in truth FORMAT (missing!)
    let unphased = compare_vcf(
        truth.as_slice(),
        query.as_slice(),
        &Config {
            match_mode: MatchMode::SitePos,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    let gt_u = unphased.genotype_stats.unwrap();
    assert_eq!(gt_u.concordant, 2);
    assert_eq!(gt_u.discordant, 0);
    assert_eq!(gt_u.missing, 1);

    // Phase-sensitive site_pos:
    //   chr1:10 -> ('|', [A, G]) == ('|', [A, G]) (concordant!)
    //   chr1:20 -> ('/', [A, G]) != ('|', [A, G]) (discordant!)
    //   chr1:30 -> missing
    let phased = compare_vcf(
        truth.as_slice(),
        query.as_slice(),
        &Config {
            match_mode: MatchMode::SitePos,
            phase_sensitive: true,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    let gt_p = phased.genotype_stats.unwrap();
    assert_eq!(gt_p.concordant, 1);
    assert_eq!(gt_p.discordant, 1);
    assert_eq!(gt_p.missing, 1);
}

#[test]
fn limits_are_enforced_independently_per_port() {
    let tiny = Limits::new(1024, 2);
    let err_t = compare_vcf(TRUTH_VCF, HEADER_ONLY_VCF, &Config::default(), &tiny).unwrap_err();
    assert!(err_t.is_limit());
    assert!(matches!(
        err_t,
        Error::VcfIo {
            port: Port::Truth,
            ..
        }
    ));

    let err_q = compare_vcf(HEADER_ONLY_VCF, QUERY_VCF, &Config::default(), &tiny).unwrap_err();
    assert!(err_q.is_limit());
    assert!(matches!(
        err_q,
        Error::VcfIo {
            port: Port::Query,
            ..
        }
    ));
}

#[test]
fn randomized_conservation_and_symmetry_invariants() {
    // Deterministic xorshift64 PRNG (zero external deps).
    let mut state: u64 = 0x5EED_C0AC_0DDA_7CE1;
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let chroms = ["chr1", "chr2", "chrX"];
    let bases = ["A", "C", "G", "T"];
    let gts = ["0/0", "0/1", "1/0", "1/1", "0|1", "1|0", "./.", "0/."];

    for _trial in 0..40 {
        let n_t = (next_u64() % 20) as usize;
        let n_q = (next_u64() % 20) as usize;
        let mut build_vcf = |n: usize| -> Vec<u8> {
            let mut out = String::from(
                "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
            );
            for _ in 0..n {
                let c = chroms[(next_u64() as usize) % chroms.len()];
                let pos = 1 + (next_u64() % 25);
                let r = bases[(next_u64() as usize) % 4];
                let a = bases[(next_u64() as usize) % 4];
                let filter = if next_u64() % 3 == 0 {
                    "LowQual"
                } else {
                    "PASS"
                };
                let gt = gts[(next_u64() as usize) % gts.len()];
                out.push_str(&format!(
                    "{c}\t{pos}\t.\t{r}\t{a}\t50\t{filter}\t.\tGT\t{gt}\n"
                ));
            }
            out.into_bytes()
        };

        let truth = build_vcf(n_t);
        let query = build_vcf(n_q);

        for mode in [MatchMode::ExactAllele, MatchMode::SitePos] {
            for pass_only in [false, true] {
                for phase_sensitive in [false, true] {
                    let cfg = Config::new(
                        mode,
                        pass_only,
                        true,
                        0,
                        phase_sensitive,
                        ChromMismatchPolicy::Ignore,
                    );
                    let fwd =
                        compare_vcf(truth.as_slice(), query.as_slice(), &cfg, &Limits::default())
                            .unwrap();
                    let rev =
                        compare_vcf(query.as_slice(), truth.as_slice(), &cfg, &Limits::default())
                            .unwrap();

                    // Exact conservation laws
                    assert_eq!(fwd.truth_count, fwd.true_positives + fwd.false_negatives);
                    assert_eq!(fwd.query_count, fwd.true_positives + fwd.false_positives);
                    let sum_tp: u64 = fwd.by_chrom.iter().map(|c| c.true_positives).sum();
                    let sum_fp: u64 = fwd.by_chrom.iter().map(|c| c.false_positives).sum();
                    let sum_fn: u64 = fwd.by_chrom.iter().map(|c| c.false_negatives).sum();
                    assert_eq!(sum_tp, fwd.true_positives);
                    assert_eq!(sum_fp, fwd.false_positives);
                    assert_eq!(sum_fn, fwd.false_negatives);

                    let gt = fwd.genotype_stats.unwrap();
                    assert_eq!(gt.compared, gt.concordant + gt.discordant);
                    assert_eq!(gt.compared + gt.missing, fwd.true_positives);

                    // Exact swap symmetry: swapping truth <-> query swaps FP <-> FN and preserves TP & GT stats!
                    assert_eq!(fwd.true_positives, rev.true_positives);
                    assert_eq!(fwd.false_positives, rev.false_negatives);
                    assert_eq!(fwd.false_negatives, rev.false_positives);
                    assert_eq!(fwd.genotype_stats, rev.genotype_stats);
                }
            }
        }
    }

    // Smoke-check parse_config round-trip
    assert!(parse_config(b"{}").is_ok());
}

#[test]
fn unphased_exact_allele_distinguishes_haploid_polyploid_and_multiallelic_other() {
    let truth = b"##fileformat=VCFv4.2\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                  chrX\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0\n\
                  chrX\t20\t.\tA\tG\t50\tPASS\t.\tGT\t1\n\
                  chr1\t30\t.\tA\tG\t50\tPASS\t.\tGT\t0/0/1\n\
                  chr1\t40\t.\tA\tG\t50\tPASS\t.\tGT\t0/1/0\n\
                  chr1\t50\t.\tA\tG,T\t50\tPASS\t.\tGT\t0/2\n\
                  chr1\t60\t.\tA\tG,T\t50\tPASS\t.\tGT\t1/2\n\
                  chr1\t70\t.\tA\tG,T\t50\tPASS\t.\tGT\t2/2\n";
    let query = b"##fileformat=VCFv4.2\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                  chrX\t10\t.\tA\tG\t50\tPASS\t.\tGT\t1\n\
                  chrX\t20\t.\tA\tG\t50\tPASS\t.\tGT\t1\n\
                  chr1\t30\t.\tA\tG\t50\tPASS\t.\tGT\t0/1/1\n\
                  chr1\t40\t.\tA\tG\t50\tPASS\t.\tGT\t0/0/1\n\
                  chr1\t50\t.\tA\tG,T\t50\tPASS\t.\tGT\t1/2\n\
                  chr1\t60\t.\tA\tG,T\t50\tPASS\t.\tGT\t2/1\n\
                  chr1\t70\t.\tA\tG,T\t50\tPASS\t.\tGT\t1/2\n";

    // ExactAllele yields 10 matched allele keys (3 multiallelic sites x 2 ALT alleles + 4 biallelic):
    //   chrX:10 A->G: [Ref] vs [TargetAlt] -> DISCORDANT
    //   chrX:20 A->G: [TargetAlt] vs [TargetAlt] -> CONCORDANT
    //   chr1:30 A->G: [Ref,Ref,TargetAlt] vs [Ref,TargetAlt,TargetAlt] -> DISCORDANT
    //   chr1:40 A->G: [Ref,TargetAlt,Ref] vs [Ref,Ref,TargetAlt] -> CONCORDANT
    //   chr1:50 A->G (a_idx=1): [Ref,OtherAlt] vs [TargetAlt,OtherAlt] -> DISCORDANT
    //   chr1:50 A->T (a_idx=2): [Ref,TargetAlt] vs [OtherAlt,TargetAlt] -> DISCORDANT
    //   chr1:60 A->G (a_idx=1): [TargetAlt,OtherAlt] vs [OtherAlt,TargetAlt] -> CONCORDANT
    //   chr1:60 A->T (a_idx=2): [OtherAlt,TargetAlt] vs [TargetAlt,OtherAlt] -> CONCORDANT
    //   chr1:70 A->G (a_idx=1): [OtherAlt,OtherAlt] vs [TargetAlt,OtherAlt] -> DISCORDANT
    //   chr1:70 A->T (a_idx=2): [TargetAlt,TargetAlt] vs [OtherAlt,TargetAlt] -> DISCORDANT
    let cfg = Config::default();
    let report = compare_vcf(truth.as_slice(), query.as_slice(), &cfg, &Limits::default()).unwrap();
    let gt = report.genotype_stats.unwrap();
    assert_eq!(report.true_positives, 10);
    assert_eq!(gt.compared, 10);
    assert_eq!(gt.concordant, 4);
    assert_eq!(gt.discordant, 6);
    assert_eq!(gt.missing, 0);
}
