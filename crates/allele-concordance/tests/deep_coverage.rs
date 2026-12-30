#![forbid(unsafe_code)]

use std::io::{self, Read};

use moonwater_allele_concordance::{
    compare_allele_counts, compare_allele_counts_bytes, parse_config, AlleleConcordanceStream,
    Config, Error, Limits, Verdict,
};

const NORMAL_MATCHED: &[u8] = include_bytes!("../fixtures/normal-matched.json");
const TUMOR_MATCHED: &[u8] = include_bytes!("../fixtures/tumor-matched.json");
const SAMPLE_SWAPPED: &[u8] = include_bytes!("../fixtures/sample-swapped.json");
const LOW_DEPTH: &[u8] = include_bytes!("../fixtures/low-depth.json");
const INVALID_INCONSISTENT: &[u8] = include_bytes!("../fixtures/invalid-inconsistent.json");
const EXPECTED_MATCHED: &[u8] = include_bytes!("../fixtures/expected-matched.json");
const EXPECTED_SWAPPED: &[u8] = include_bytes!("../fixtures/expected-swapped.json");
const EXPECTED_INSUFFICIENT: &[u8] = include_bytes!("../fixtures/expected-insufficient.json");

struct OneByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> OneByteReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
}

impl Read for OneByteReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }
        buf[0] = self.data[self.pos];
        self.pos += 1;
        Ok(1)
    }
}

fn empty_sites_json() -> &'static [u8] {
    br#"{"sites":[]}"#
}

fn make_sites_json(sites: &[(&str, u64, &str, &str, u64, u64)]) -> Vec<u8> {
    let mut s = String::from("{\"sites\":[");
    for (i, (chrom, pos, r, a, alt, depth)) in sites.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let ref_count = depth - alt;
        s.push_str(&format!(
            "{{\"chrom\":\"{chrom}\",\"pos\":{pos},\"ref\":\"{r}\",\"alt\":\"{a}\",\"refCount\":{ref_count},\"altCount\":{alt},\"depth\":{depth}}}"
        ));
    }
    s.push_str("]}");
    s.into_bytes()
}

#[test]
fn golden_matched_swapped_and_insufficient_verdicts() {
    let cfg = Config::default();
    let lim = Limits::default();

    let matched = compare_allele_counts_bytes(NORMAL_MATCHED, TUMOR_MATCHED, &cfg, &lim).unwrap();
    assert_eq!(matched.verdict, Verdict::Matched);
    assert_eq!(matched.to_canonical_json().as_bytes(), EXPECTED_MATCHED);

    let swapped = compare_allele_counts_bytes(TUMOR_MATCHED, SAMPLE_SWAPPED, &cfg, &lim).unwrap();
    assert_eq!(swapped.verdict, Verdict::SwappedOrUnrelated);
    assert_eq!(swapped.to_canonical_json().as_bytes(), EXPECTED_SWAPPED);

    let insuff = compare_allele_counts_bytes(TUMOR_MATCHED, LOW_DEPTH, &cfg, &lim).unwrap();
    assert_eq!(insuff.verdict, Verdict::InsufficientSites);
    assert_eq!(insuff.to_canonical_json().as_bytes(), EXPECTED_INSUFFICIENT);
}

#[test]
fn empty_and_zero_overlap_inputs_emit_insufficient_sites_with_null_ratios() {
    let cfg = Config::default();
    let lim = Limits::default();

    let empty =
        compare_allele_counts_bytes(empty_sites_json(), empty_sites_json(), &cfg, &lim).unwrap();
    assert_eq!(empty.sample_a_site_count, 0);
    assert_eq!(empty.sample_b_site_count, 0);
    assert_eq!(empty.shared_sites, 0);
    assert_eq!(empty.verdict, Verdict::InsufficientSites);
    assert!(empty.exact_concordance.is_none());
    assert!(empty.loh_aware_concordance.is_none());
    assert!(empty.opposite_hom_rate.is_none());
    assert!(empty.mean_abs_af_diff.is_none());

    // Non-empty disjoint sites on same chromosome naming scheme -> 0 shared sites
    let a = make_sites_json(&[("chr1", 100, "A", "G", 0, 50)]);
    let b = make_sites_json(&[("chr1", 200, "A", "G", 50, 50)]);
    let disjoint = compare_allele_counts_bytes(&a, &b, &cfg, &lim).unwrap();
    assert_eq!(disjoint.shared_sites, 0);
    assert_eq!(disjoint.verdict, Verdict::InsufficientSites);
}

#[test]
fn all_config_thresholds_control_genotype_calling_and_verdict() {
    // 2 shared sites: site1 is HomRef vs HomAlt (opposite hom), site2 is Het (0.20 -> ambiguous by default) vs Het (0.50)
    let a = make_sites_json(&[
        ("chr1", 100, "A", "G", 0, 30),  // AF = 0.00 -> HomRef
        ("chr1", 200, "C", "T", 6, 30),  // AF = 0.20 -> Ambiguous under [0.10, 0.25)
        ("chr1", 300, "G", "A", 15, 30), // AF = 0.50 -> Het
    ]);
    let b = make_sites_json(&[
        ("chr1", 100, "A", "G", 30, 30), // AF = 1.00 -> HomAlt (opposite hom!)
        ("chr1", 200, "C", "T", 15, 30), // AF = 0.50 -> Het
        ("chr1", 300, "G", "A", 30, 30), // AF = 1.00 -> HomAlt (LOH-compatible with Het)
    ]);

    // With min_depth = 31, all sites become low_depth
    let high_depth = Config {
        min_depth: 31,
        min_informative_sites: 1,
        ..Config::default()
    };
    let s1 = compare_allele_counts_bytes(&a, &b, &high_depth, &Limits::default()).unwrap();
    assert_eq!(s1.low_depth_sites, 3);
    assert_eq!(s1.depth_passing_sites, 0);
    assert_eq!(s1.verdict, Verdict::InsufficientSites);

    // Widen het_min_af to 0.15 so site2 becomes Het vs Het (exact match), allow 1 opposite hom, min_concordance = 0.60
    let lenient = Config {
        min_depth: 10,
        hom_ref_max_af: "0.05".to_string(),
        het_min_af: "0.15".to_string(),
        het_max_af: "0.80".to_string(),
        hom_alt_min_af: "0.95".to_string(),
        min_informative_sites: 2,
        min_concordance: "0.60".to_string(),
        max_opposite_hom_sites: 1,
    };
    let s2 = compare_allele_counts_bytes(&a, &b, &lenient, &Limits::default()).unwrap();
    assert_eq!(s2.informative_sites, 3);
    assert_eq!(s2.ambiguous_af_sites, 0);
    assert_eq!(s2.exact_match_sites, 1);
    assert_eq!(s2.loh_compatible_sites, 2);
    assert_eq!(s2.opposite_hom_sites, 1);
    assert_eq!(s2.verdict, Verdict::Matched);

    // Same thresholds but max_opposite_hom_sites = 0 flips verdict to SwappedOrUnrelated
    let strict_opp = Config {
        max_opposite_hom_sites: 0,
        ..lenient
    };
    let s3 = compare_allele_counts_bytes(&a, &b, &strict_opp, &Limits::default()).unwrap();
    assert_eq!(s3.verdict, Verdict::SwappedOrUnrelated);
}

#[test]
fn parse_config_covers_all_fields_and_rejects_invalid_configs() {
    let parsed = parse_config(
        br#"{
            "minDepth": 25,
            "homRefMaxAf": "0.08",
            "hetMinAf": "0.20",
            "hetMaxAf": "0.80",
            "homAltMinAf": "0.92",
            "minInformativeSites": 5,
            "minConcordance": "0.85",
            "maxOppositeHomSites": 2
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.min_depth, 25);
    assert_eq!(parsed.hom_ref_max_af, "0.08");
    assert_eq!(parsed.het_min_af, "0.20");
    assert_eq!(parsed.het_max_af, "0.80");
    assert_eq!(parsed.hom_alt_min_af, "0.92");
    assert_eq!(parsed.min_informative_sites, 5);
    assert_eq!(parsed.min_concordance, "0.85");
    assert_eq!(parsed.max_opposite_hom_sites, 2);
    assert!(parsed.validate().is_ok());

    for bad in [
        &b"{\"minDepth\":0}"[..],
        &b"{\"minInformativeSites\":0}"[..],
        &b"{\"homRefMaxAf\":\"0.30\",\"hetMinAf\":\"0.25\"}"[..],
        &b"{\"hetMinAf\":\"0.80\",\"hetMaxAf\":\"0.75\"}"[..],
        &b"{\"hetMaxAf\":\"0.95\",\"homAltMinAf\":\"0.90\"}"[..],
        &b"{\"minConcordance\":\"1.01\"}"[..],
        &b"{\"minConcordance\":\"-0.1\"}"[..],
        &b"{\"unknown\":1}"[..],
        &b"{\"minDepth\":10,\"minDepth\":20}"[..],
        &b"{} trailing"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(err.is_config());
        assert_eq!(err.kind_name(), "invalid_config");
        assert!(!err.is_limit());
        assert!(err.port().is_none());
    }
}

#[test]
fn error_kinds_inconsistent_counts_chrom_mismatch_limits_and_malformed() {
    let cfg = Config::default();
    let lim = Limits::default();

    // Inconsistent counts fixture (ref + alt > depth)
    let err =
        compare_allele_counts_bytes(INVALID_INCONSISTENT, NORMAL_MATCHED, &cfg, &lim).unwrap_err();
    assert_eq!(err.port(), Some("sampleA"));
    assert!(!err.is_limit());

    // Chrom naming mismatch (chr1 vs 1)
    let ucsc = make_sites_json(&[("chr1", 100, "A", "G", 25, 50)]);
    let ensembl = make_sites_json(&[("1", 100, "A", "G", 25, 50)]);
    let err = compare_allele_counts_bytes(&ucsc, &ensembl, &cfg, &lim).unwrap_err();
    assert!(matches!(err, Error::ChromMismatch { .. }));
    assert_eq!(err.kind_name(), "chrom_mismatch");

    // Malformed JSON / empty bytes / invalid UTF-8
    for bad in [&b""[..], &b"not json"[..], &b"{}"[..], &[0xff, 0xfe]] {
        let err = compare_allele_counts_bytes(NORMAL_MATCHED, bad, &cfg, &lim).unwrap_err();
        assert_eq!(err.port(), Some("sampleB"));
    }

    // max_input_bytes limit
    let err = compare_allele_counts(
        OneByteReader::new(NORMAL_MATCHED),
        OneByteReader::new(TUMOR_MATCHED),
        &cfg,
        &Limits::new(32, 1000),
    )
    .unwrap_err();
    assert!(err.is_limit());
    assert_eq!(err.kind_name(), "input_too_large");

    // max_sites limit
    let err = compare_allele_counts_bytes(
        NORMAL_MATCHED,
        TUMOR_MATCHED,
        &cfg,
        &Limits::new(1024 * 1024, 1),
    )
    .unwrap_err();
    assert!(err.is_limit());
}

#[test]
fn chunk_boundary_invariance_one_byte_reader_and_push_stream_lifecycle() {
    let cfg = Config::default();
    let lim = Limits::default();

    // 1. One-byte readers on both inputs
    let via_1b = compare_allele_counts(
        OneByteReader::new(NORMAL_MATCHED),
        OneByteReader::new(TUMOR_MATCHED),
        &cfg,
        &lim,
    )
    .unwrap();
    assert_eq!(via_1b.to_canonical_json().as_bytes(), EXPECTED_MATCHED);

    // 2. Push stream fed 1 byte at a time
    let mut stream = AlleleConcordanceStream::new(cfg.clone(), lim).unwrap();
    for b in NORMAL_MATCHED.chunks(1) {
        stream.push_sample_a(b).unwrap();
    }
    stream.end_sample_a().unwrap();
    for b in TUMOR_MATCHED.chunks(1) {
        stream.push_sample_b(b).unwrap();
    }
    stream.end_sample_b().unwrap();
    let via_stream = stream.finish().unwrap();
    assert_eq!(via_stream, via_1b);

    // 3. Push stream lifecycle errors (push after end, double end, finish early, limit breach)
    let mut s = AlleleConcordanceStream::new(cfg.clone(), Limits::new(16, 100)).unwrap();
    let err = s.push_sample_a(NORMAL_MATCHED).unwrap_err();
    assert!(err.is_limit());
    assert_eq!(err.port(), Some("sampleA"));

    let mut s2 = AlleleConcordanceStream::new(cfg, lim).unwrap();
    s2.push_sample_a(empty_sites_json()).unwrap();
    s2.end_sample_a().unwrap();
    assert!(s2.push_sample_a(b"x").unwrap_err().is_config());
    assert!(s2.end_sample_a().unwrap_err().is_config());
    // Finish before sampleB ended
    assert!(s2.finish().unwrap_err().is_config());
}
