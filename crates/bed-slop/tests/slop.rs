//! Conformance, invariant, boundary clamping, strand-aware, and edge-case tests
//! for `moonwater.bed-slop` v0.1.0.

use std::io::BufReader;

use moonwater_bed_slop::{
    parse_config, slop_intervals, ChromMismatchPolicy, Config, Error, Limits,
};
use moonwater_bedio::{ErrorKind as BedIoErrorKind, GenomeErrorKind};

fn run_slop(intervals: &[u8], genome: &[u8], config: Config) -> Vec<u8> {
    let mut out = Vec::new();
    let r1 = slop_intervals(intervals, genome, &mut out, &config, &Limits::default()).unwrap();
    let mut out_chunked = Vec::new();
    let r2 = slop_intervals(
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
fn hand_derived_unstranded_and_strand_aware_preserving_order_and_extra_columns() {
    let genome = b"# reference genome\nchr1\t50\nchr2\t100\n";
    let intervals = b"# BED6+ intervals\n\
                      track name=demo\n\
                      chr1\t10\t20\tgeneA\t100\t+\textra1\n\
                      chr1\t5\t15\tgeneB\t200\t-\textra2\n\
                      chr2\t92\t100\tedge_right\t50\t+\ttail\n\
                      chr2\t0\t8\tedge_left\t75\t-\thead\n";

    let out_unstranded = run_slop(
        intervals,
        genome,
        Config::new(5, 10, false, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_unstranded).unwrap(),
        "chr1\t5\t30\tgeneA\t100\t+\textra1\n\
         chr1\t0\t25\tgeneB\t200\t-\textra2\n\
         chr2\t87\t100\tedge_right\t50\t+\ttail\n\
         chr2\t0\t18\tedge_left\t75\t-\thead\n"
    );

    let out_stranded = run_slop(
        intervals,
        genome,
        Config::new(5, 10, true, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_stranded).unwrap(),
        "chr1\t5\t30\tgeneA\t100\t+\textra1\n\
         chr1\t0\t20\tgeneB\t200\t-\textra2\n\
         chr2\t87\t100\tedge_right\t50\t+\ttail\n\
         chr2\t0\t13\tedge_left\t75\t-\thead\n"
    );
}

#[test]
fn bed3_clamping_overflow_safety_fai_genome_and_empty_input() {
    let fai = b"chr1\t50\t0\t60\t61\r\nchr2\t100\t55\t60\t61\r\n";
    let bed3 = b"chr1\t10\t20\r\nchr2\t0\t5\r\n";

    // Overflow-safe saturating extension with u64::MAX clamps cleanly to [0, chrom_size]
    let out_max = run_slop(
        bed3,
        fai,
        Config::new(u64::MAX, u64::MAX, false, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_max).unwrap(),
        "chr1\t0\t50\nchr2\t0\t100\n"
    );

    // Zero extension preserves coordinates and normalizes CRLF -> LF
    let out_zero = run_slop(
        bed3,
        fai,
        Config::new(0, 0, false, ChromMismatchPolicy::Reject),
    );
    assert_eq!(
        std::str::from_utf8(&out_zero).unwrap(),
        "chr1\t10\t20\nchr2\t0\t5\n"
    );

    // Empty / header-only intervals emits 0 bytes
    let out_empty = run_slop(
        b"# comments only\nbrowser position chr1:1-50\n",
        fai,
        Config::new(5, 5, true, ChromMismatchPolicy::Reject),
    );
    assert!(out_empty.is_empty());
}

#[test]
fn rejects_invalid_strand_mismatch_unknown_chrom_and_oob() {
    let genome = b"chr1\t50\nchrM\t100\n";

    // 1. Strand-aware rejects BED3 (<6 columns)
    let mut out = Vec::new();
    let err = slop_intervals(
        b"chr1\t10\t20\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::new(5, 5, true, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(err, Error::InvalidStrand { line: 1, record: 0 }));

    // 2. Strand-aware rejects '.' or arbitrary strand tokens without echoing raw text
    let err = slop_intervals(
        b"chr1\t10\t20\tname\t0\tSECRET_PHI_STRAND\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::new(5, 5, true, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert!(matches!(err, Error::InvalidStrand { line: 1, record: 0 }));
    assert!(!err.to_string().contains("SECRET_PHI_STRAND"));

    // 3. Silent contig mismatch (1 vs chr1, MT vs chrM) fails with 0 output bytes
    let err = slop_intervals(
        b"MT\t10\t20\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::new(5, 5, false, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    match err {
        Error::ChromNamingMismatch {
            intervals_chrom,
            genome_chrom,
        } => {
            assert_eq!(intervals_chrom, "MT");
            assert_eq!(genome_chrom, "chrM");
        }
        other => panic!("expected ChromNamingMismatch, got {other:?}"),
    }

    // Under Ignore policy, fails with UnknownChrom
    let err = slop_intervals(
        b"MT\t10\t20\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::new(5, 5, false, ChromMismatchPolicy::Ignore),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::UnknownChrom {
            line: 1,
            record: 0,
            ..
        }
    ));

    // 4. Out-of-bounds end > chrom_size fails closed (never silently clamped)
    let err = slop_intervals(
        b"chr1\t40\t51\n".as_slice(),
        genome.as_slice(),
        &mut out,
        &Config::new(0, 0, false, ChromMismatchPolicy::Reject),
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
    let err = slop_intervals(
        b"".as_slice(),
        b"".as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Genome(ref g) if g.kind() == GenomeErrorKind::EmptyGenome
    ));

    // Compressed intervals
    let err = slop_intervals(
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
    let err = slop_intervals(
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
        parse_config(
            br#"{"left":10,"right":25,"strandAware":true,"chromMismatchPolicy":"ignore"}"#
        )
        .unwrap(),
        Config::new(10, 25, true, ChromMismatchPolicy::Ignore)
    );
    assert!(parse_config(br#"{"left":-1}"#).is_err());
    assert!(parse_config(br#"{"left":1.5}"#).is_err());
    assert!(parse_config(br#"{"left":01}"#).is_err());
    assert!(parse_config(br#"{"strandAware":"true"}"#).is_err());
    assert!(parse_config(br#"{"left":1,"left":2}"#).is_err());
    assert!(parse_config(br#"{"unknown":0}"#).is_err());
    assert!(parse_config(b"{} trailing").is_err());
}
