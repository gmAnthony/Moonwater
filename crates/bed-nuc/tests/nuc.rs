//! Conformance, invariant, edge-case, and limit tests for `moonwater.bed-nuc`.

use std::io::{BufReader, Cursor};

use moonwater_bed_nuc::{
    format_fraction_fixed6, parse_config, profile_intervals, ChromMismatchPolicy, Config, Error,
    GcDenominator, Limits,
};

const REFERENCE_FA: &[u8] = include_bytes!("../fixtures/reference.fa");
const INTERVALS_BED: &[u8] = include_bytes!("../fixtures/intervals.bed");
const EXPECTED_TOTAL: &[u8] = include_bytes!("../fixtures/expected-total.bed");
const EXPECTED_ACGT: &[u8] = include_bytes!("../fixtures/expected-acgt.bed");
const EMPTY_BED: &[u8] = include_bytes!("../fixtures/empty.bed");
const INTERVALS_NO_CHR: &[u8] = include_bytes!("../fixtures/intervals-no-chr.bed");
const INTERVALS_OOB: &[u8] = include_bytes!("../fixtures/intervals-out-of-bounds.bed");
const INTERVALS_MISSING: &[u8] = include_bytes!("../fixtures/intervals-missing-chrom.bed");

#[test]
fn matches_exact_fixtures_for_total_and_acgt_denominators() {
    let mut out_total = Vec::new();
    let rep_total = profile_intervals(
        INTERVALS_BED,
        REFERENCE_FA,
        &mut out_total,
        &Config::new(GcDenominator::Total, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_total, EXPECTED_TOTAL);
    assert_eq!(rep_total.reference_contigs, 3);
    assert_eq!(rep_total.intervals_read, 5);
    assert_eq!(rep_total.emitted_records, 5);
    assert_eq!(rep_total.total_bases, 16 + 8 + 4 + 24 + 3);

    let mut out_acgt = Vec::new();
    let rep_acgt = profile_intervals(
        INTERVALS_BED,
        REFERENCE_FA,
        &mut out_acgt,
        &Config::new(GcDenominator::Acgt, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_acgt, EXPECTED_ACGT);
    assert_eq!(rep_acgt, rep_total);
}

#[test]
fn exact_round_half_to_even_ties_with_zero_floats() {
    let fmt = |n: u64, d: u64| {
        let mut s = String::new();
        format_fraction_fixed6(n, d, &mut s);
        s
    };

    // Exact denominator 0 -> "."
    assert_eq!(fmt(0, 0), ".");

    // Exact 0 and 1
    assert_eq!(fmt(0, 10), "0.000000");
    assert_eq!(fmt(10, 10), "1.000000");

    // Exact midpoint ties at 6th decimal place (1/128 = 0.0078125, 3/128 = 0.0234375)
    assert_eq!(fmt(1, 128), "0.007812"); // even -> round down
    assert_eq!(fmt(3, 128), "0.023438"); // odd -> round up
    assert_eq!(fmt(5, 128), "0.039062"); // 0.0390625 -> even -> round down
    assert_eq!(fmt(7, 128), "0.054688"); // 0.0546875 -> odd -> round up

    // Exact 0.5 / 1_000_000 = 1 / 2_000_000 ties
    assert_eq!(fmt(1, 2_000_000), "0.000000"); // 0.0000005 -> even 0
    assert_eq!(fmt(3, 2_000_000), "0.000002"); // 0.0000015 -> even 2
    assert_eq!(fmt(5, 2_000_000), "0.000002"); // 0.0000025 -> even 2
    assert_eq!(fmt(7, 2_000_000), "0.000004"); // 0.0000035 -> even 4
    assert_eq!(fmt(1_999_999, 2_000_000), "1.000000"); // 0.9999995 -> carries to 1.000000

    // Repeating thirds / sixths
    assert_eq!(fmt(1, 3), "0.333333");
    assert_eq!(fmt(2, 3), "0.666667");
    assert_eq!(fmt(1, 6), "0.166667");
    assert_eq!(fmt(5, 6), "0.833333");
}

#[test]
fn empty_bed_and_empty_fasta_rules() {
    // Empty BED with non-empty FASTA -> 0 output bytes
    let mut out = Vec::new();
    let rep = profile_intervals(
        EMPTY_BED,
        REFERENCE_FA,
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert!(out.is_empty());
    assert_eq!(rep.reference_contigs, 3);
    assert_eq!(rep.intervals_read, 0);
    assert_eq!(rep.emitted_records, 0);

    // Empty BED with empty FASTA -> allowed, 0 output bytes
    let mut out2 = Vec::new();
    let rep2 = profile_intervals(
        EMPTY_BED,
        b"".as_slice(),
        &mut out2,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert!(out2.is_empty());
    assert_eq!(rep2.reference_contigs, 0);
    assert_eq!(rep2.intervals_read, 0);

    // Non-empty BED with empty FASTA -> fails closed with EmptyReference and 0 output bytes
    let mut out3 = Vec::new();
    let err = profile_intervals(
        INTERVALS_BED,
        b"".as_slice(),
        &mut out3,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::EmptyReference));
    assert_eq!(err.kind_name(), "empty_reference");
    assert_eq!(err.port(), Some("reference"));
    assert!(out3.is_empty());
}

#[test]
fn fails_closed_with_zero_output_on_chrom_mismatch_unknown_and_oob() {
    // 1. chrom_naming_mismatch (1/MT vs chr1/chrM)
    let mut out_mm = Vec::new();
    let err_mm = profile_intervals(
        INTERVALS_NO_CHR,
        REFERENCE_FA,
        &mut out_mm,
        &Config::new(GcDenominator::Total, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_mm.is_empty());
    assert_eq!(err_mm.kind_name(), "chrom_naming_mismatch");
    assert!(matches!(
        err_mm,
        Error::ChromNamingMismatch {
            ref intervals_chrom,
            ref reference_chrom
        } if intervals_chrom == "1" && reference_chrom == "chr1"
    ));

    // Under chromMismatchPolicy=ignore, 1 is reported as unknown_chrom
    let mut out_ig = Vec::new();
    let err_ig = profile_intervals(
        INTERVALS_NO_CHR,
        REFERENCE_FA,
        &mut out_ig,
        &Config::new(GcDenominator::Total, ChromMismatchPolicy::Ignore),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_ig.is_empty());
    assert_eq!(err_ig.kind_name(), "unknown_chrom");
    assert_eq!(err_ig.line(), Some(1));
    assert_eq!(err_ig.record(), Some(0));

    // If an interval has a normalized mismatch followed by an exact match, it is UnknownChrom (not global mismatch)
    let mixed = b"1\t0\t5\nchr1\t0\t5\n";
    let mut out_mixed = Vec::new();
    let err_mixed = profile_intervals(
        mixed.as_slice(),
        REFERENCE_FA,
        &mut out_mixed,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_mixed.is_empty());
    assert_eq!(err_mixed.kind_name(), "unknown_chrom");

    // 2. Out-of-bounds on second record MUST emit 0 bytes
    let mut out_oob = Vec::new();
    let err_oob = profile_intervals(
        INTERVALS_OOB,
        REFERENCE_FA,
        &mut out_oob,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_oob.is_empty());
    assert_eq!(err_oob.kind_name(), "out_of_bounds");
    assert_eq!(err_oob.port(), Some("intervals"));
    assert_eq!(err_oob.line(), Some(2));
    assert_eq!(err_oob.record(), Some(1));

    // 3. Missing contig on second record MUST emit 0 bytes
    let mut out_unk = Vec::new();
    let err_unk = profile_intervals(
        INTERVALS_MISSING,
        REFERENCE_FA,
        &mut out_unk,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_unk.is_empty());
    assert_eq!(err_unk.kind_name(), "unknown_chrom");
    assert_eq!(err_unk.port(), Some("intervals"));
    assert_eq!(err_unk.line(), Some(2));
    assert_eq!(err_unk.record(), Some(1));
}

#[test]
fn rejects_duplicate_contig_and_compressed_inputs() {
    let dup_fa = b">chr1\nACGT\n>chr1 second\nTGCA\n";
    let mut out = Vec::new();
    let err = profile_intervals(
        EMPTY_BED,
        dup_fa.as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert_eq!(err.kind_name(), "duplicate_chrom");
    assert_eq!(err.port(), Some("reference"));
    assert_eq!(err.record(), Some(1));

    // Compressed FASTA rejected even when BED is empty
    let gz_magic = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
    let err_gz_fa = profile_intervals(
        EMPTY_BED,
        gz_magic.as_slice(),
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err_gz_fa.kind_name(), "compressed_input");
    assert_eq!(err_gz_fa.port(), Some("reference"));

    // Compressed BED rejected
    let err_gz_bed = profile_intervals(
        gz_magic.as_slice(),
        REFERENCE_FA,
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err_gz_bed.kind_name(), "compressed_input");
    assert_eq!(err_gz_bed.port(), Some("intervals"));
}

#[test]
fn enforces_max_input_bytes_and_max_output_bytes_with_zero_output() {
    // 1. max_input_bytes exceeded on reference
    let lim_ref = Limits {
        max_input_bytes: 16,
        ..Limits::default()
    };
    let mut out1 = Vec::new();
    let err1 = profile_intervals(
        INTERVALS_BED,
        REFERENCE_FA,
        &mut out1,
        &Config::default(),
        &lim_ref,
    )
    .unwrap_err();
    assert!(out1.is_empty());
    assert!(err1.is_limit());
    assert_eq!(err1.kind_name(), "input_too_large");
    assert_eq!(err1.port(), Some("reference"));

    // 2. max_input_bytes exceeded combined (reference fits, reference + intervals exceeds)
    let lim_comb = Limits {
        max_input_bytes: REFERENCE_FA.len() + 20,
        ..Limits::default()
    };
    let mut out2 = Vec::new();
    let err2 = profile_intervals(
        INTERVALS_BED,
        REFERENCE_FA,
        &mut out2,
        &Config::default(),
        &lim_comb,
    )
    .unwrap_err();
    assert!(out2.is_empty());
    assert!(err2.is_limit());
    assert_eq!(err2.kind_name(), "input_too_large");
    assert_eq!(err2.port(), Some("intervals"));

    // Exact combined input length succeeds
    let lim_exact_in = Limits {
        max_input_bytes: REFERENCE_FA.len() + INTERVALS_BED.len(),
        ..Limits::default()
    };
    let mut out_exact_in = Vec::new();
    profile_intervals(
        INTERVALS_BED,
        REFERENCE_FA,
        &mut out_exact_in,
        &Config::default(),
        &lim_exact_in,
    )
    .unwrap();
    assert_eq!(out_exact_in, EXPECTED_TOTAL);

    // 3. max_output_bytes exceeded by 1 byte -> 0 bytes emitted!
    let lim_out = Limits {
        max_output_bytes: EXPECTED_TOTAL.len() - 1,
        ..Limits::default()
    };
    let mut out3 = Vec::new();
    let err3 = profile_intervals(
        INTERVALS_BED,
        REFERENCE_FA,
        &mut out3,
        &Config::default(),
        &lim_out,
    )
    .unwrap_err();
    assert!(out3.is_empty());
    assert!(err3.is_limit());
    assert_eq!(err3.kind_name(), "output_too_large");

    // Exact output length succeeds
    let lim_exact_out = Limits {
        max_output_bytes: EXPECTED_TOTAL.len(),
        ..Limits::default()
    };
    let mut out_exact = Vec::new();
    profile_intervals(
        INTERVALS_BED,
        REFERENCE_FA,
        &mut out_exact,
        &Config::default(),
        &lim_exact_out,
    )
    .unwrap();
    assert_eq!(out_exact, EXPECTED_TOTAL);
}

#[test]
fn invariance_across_crlf_wrapping_and_one_byte_bufreader() {
    // Convert inputs to CRLF and wrap FASTA at 3 bp per line
    let crlf_intervals = String::from_utf8(INTERVALS_BED.to_vec())
        .unwrap()
        .replace('\n', "\r\n");
    let wrapped_fa = concat!(
        ">chr1 synthetic\r\n",
        "ACG\r\nTac\r\ngtN\r\nNRY\r\nacg\r\ntGG\r\nCCa\r\natt\r\nNNN\r\nN\r\n",
        ">chr2\r\n",
        "AAAACCCC\r\nGGGGtttt\r\nNnRrYyUu\r\n",
        ">chrM\r\n",
        "acgtACGTnnNN\r\n",
    );

    let r_iv = BufReader::with_capacity(1, Cursor::new(crlf_intervals.as_bytes()));
    let r_fa = BufReader::with_capacity(1, Cursor::new(wrapped_fa.as_bytes()));
    let mut out = Vec::new();
    profile_intervals(r_iv, r_fa, &mut out, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, EXPECTED_TOTAL);
}

#[test]
fn strict_config_parsing_accepts_defaults_and_rejects_invalid_json() {
    assert_eq!(parse_config(b"{}").unwrap(), Config::default());
    assert_eq!(
        parse_config(br#"{"gcDenominator":"acgt","chromMismatchPolicy":"ignore"}"#).unwrap(),
        Config::new(GcDenominator::Acgt, ChromMismatchPolicy::Ignore)
    );
    assert_eq!(
        parse_config(br#" { "gcDenominator" : "total" } "#).unwrap(),
        Config::new(GcDenominator::Total, ChromMismatchPolicy::Reject)
    );

    for bad in [
        b"".as_slice(),
        b"[]",
        br#"{"unknown":true}"#,
        br#"{"gcDenominator":"invalid"}"#,
        br#"{"chromMismatchPolicy":"warn"}"#,
        br#"{"gcDenominator":123}"#,
        br#"{"gcDenominator":"total","gcDenominator":"acgt"}"#,
        br#"{"gcDenominator":"total"} trailing"#,
        b"\xff",
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {:?}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn fai_indexed_matches_full_reference_and_large_chunked_intervals() {
    use moonwater_bed_nuc::profile_intervals_indexed;
    use moonwater_seqio::FaiIndex;

    let fai = FaiIndex::build(Cursor::new(REFERENCE_FA)).expect("build fai");
    let mut fai_bytes = Vec::new();
    fai.write(&mut fai_bytes).unwrap();

    for denom in [GcDenominator::Total, GcDenominator::Acgt] {
        let cfg = Config::new(denom, ChromMismatchPolicy::Reject);
        let mut full_out = Vec::new();
        let full_rep = profile_intervals(
            INTERVALS_BED,
            REFERENCE_FA,
            &mut full_out,
            &cfg,
            &Limits::default(),
        )
        .unwrap();

        let mut idx_out = Vec::new();
        let idx_rep = profile_intervals_indexed(
            INTERVALS_BED,
            Cursor::new(REFERENCE_FA),
            Cursor::new(&fai_bytes),
            &mut idx_out,
            &cfg,
            &Limits::default(),
        )
        .unwrap();

        assert_eq!(idx_out, full_out);
        assert_eq!(idx_rep, full_rep);
    }

    // Large >300 KiB interval crossing the 256 KiB chunk boundary with mixed soft-masked case!
    let mut large_fa = Vec::from(b">chrBig\n".as_slice());
    let pattern = b"ACGTacgtNn";
    let mut seq = Vec::with_capacity(300_000);
    while seq.len() < 300_000 {
        seq.extend_from_slice(pattern);
    }
    for chunk in seq.chunks(80) {
        large_fa.extend_from_slice(chunk);
        large_fa.push(b'\n');
    }
    let large_fai = FaiIndex::build(Cursor::new(&large_fa)).unwrap();
    let mut large_fai_bytes = Vec::new();
    large_fai.write(&mut large_fai_bytes).unwrap();

    let bed = b"chrBig\t0\t300000\tfull_contig\nchrBig\t10\t299990\tinner\n";
    let mut full_large = Vec::new();
    let full_large_rep = profile_intervals(
        bed.as_slice(),
        large_fa.as_slice(),
        &mut full_large,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    let mut idx_large = Vec::new();
    let idx_large_rep = profile_intervals_indexed(
        bed.as_slice(),
        Cursor::new(&large_fa),
        Cursor::new(&large_fai_bytes),
        &mut idx_large,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(idx_large, full_large);
    assert_eq!(idx_large_rep, full_large_rep);
}
