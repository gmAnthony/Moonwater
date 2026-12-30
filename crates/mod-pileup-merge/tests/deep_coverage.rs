#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use moonwater_mod_pileup_merge::{
    format_fraction_6, merge_pileups, merge_pileups_bytes, parse_config, ChromMismatchPolicy,
    ChromOrder, Config, DuplicateSitePolicy, Error, Limits, ModPileupMergeStream,
};

const BATCH_1: &[u8] = include_bytes!("../fixtures/batch-1.bed");
const BATCH_2: &[u8] = include_bytes!("../fixtures/batch-2.bed");
const EXPECTED_MERGED: &[u8] = include_bytes!("../fixtures/expected-merged.bed");
const EXPECTED_MINCOV3: &[u8] = include_bytes!("../fixtures/expected-mincov3.bed");
const MISMATCH_ENSEMBL: &[u8] = include_bytes!("../fixtures/mismatch-ensembl.bed");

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

struct FailingWriter;

impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "write failed"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn empty_monoid_identity_commutativity_and_associativity_laws() {
    let cfg = Config::default();
    let lim = Limits::default();

    // Empty + Empty = Empty
    assert!(merge_pileups_bytes(b"", b"", &cfg, &lim)
        .unwrap()
        .is_empty());

    // Left & right identity: merge(A, empty) == merge(empty, A)
    let id_l = merge_pileups_bytes(BATCH_1, b"", &cfg, &lim).unwrap();
    let id_r = merge_pileups_bytes(b"", BATCH_1, &cfg, &lim).unwrap();
    assert_eq!(id_l, id_r);

    // Commutativity under Lexicographic: merge(A, B) == merge(B, A) == golden
    let ab = merge_pileups_bytes(BATCH_1, BATCH_2, &cfg, &lim).unwrap();
    let ba = merge_pileups_bytes(BATCH_2, BATCH_1, &cfg, &lim).unwrap();
    assert_eq!(ab, EXPECTED_MERGED);
    assert_eq!(ab, ba);

    // Associativity: merge(merge(A, B), C) == merge(A, merge(B, C))
    let batch_3 = b"chr1\t100\t101\t0.500000\t4\t2\t2\t+\nchr3\t10\t11\t1.000000\t2\t2\t0\t-\n";
    let left_assoc = merge_pileups_bytes(&ab, batch_3, &cfg, &lim).unwrap();
    let bc = merge_pileups_bytes(BATCH_2, batch_3, &cfg, &lim).unwrap();
    let right_assoc = merge_pileups_bytes(BATCH_1, &bc, &cfg, &lim).unwrap();
    assert_eq!(left_assoc, right_assoc);
}

#[test]
fn all_config_policies_min_cov_duplicate_site_chrom_order_and_mismatch() {
    let lim = Limits::default();

    // min_valid_cov = 3 matches fixture golden
    let mincov3 = merge_pileups_bytes(
        BATCH_1,
        BATCH_2,
        &Config {
            min_valid_cov: 3,
            ..Config::default()
        },
        &lim,
    )
    .unwrap();
    assert_eq!(mincov3, EXPECTED_MINCOV3);

    // Duplicate site within one stream: Reject vs Sum
    let dup_stream = b"chr1\t10\t11\t1.000000\t2\t2\t0\t+\nchr1\t10\t11\t0.000000\t2\t0\t2\t+\n";
    let err = merge_pileups_bytes(dup_stream, b"", &Config::default(), &lim).unwrap_err();
    assert!(matches!(err, Error::DuplicateSite { port: "left", .. }));
    assert_eq!(err.kind_name(), "duplicate_site");
    assert_eq!(err.port(), Some("left"));
    assert_eq!(err.line(), Some(2));
    assert_eq!(err.record(), Some(1));

    let summed = merge_pileups_bytes(
        dup_stream,
        b"",
        &Config {
            duplicate_site_policy: DuplicateSitePolicy::Sum,
            ..Config::default()
        },
        &lim,
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&summed).unwrap(),
        "chr1\t10\t11\t0.500000\t4\t2\t2\t+\n"
    );

    // ChromOrder::FirstSeen preserves left-then-right order (chr9 before chr1)
    let a = b"chr9\t10\t11\t1.000000\t1\t1\t0\t+\n";
    let b = b"chr1\t10\t11\t1.000000\t1\t1\t0\t+\n";
    let first_seen = merge_pileups_bytes(
        a,
        b,
        &Config {
            chrom_order: ChromOrder::FirstSeen,
            ..Config::default()
        },
        &lim,
    )
    .unwrap();
    let lines: Vec<&str> = std::str::from_utf8(&first_seen).unwrap().lines().collect();
    assert!(lines[0].starts_with("chr9\t"));
    assert!(lines[1].starts_with("chr1\t"));

    // ChromMismatchPolicy::Reject vs Ignore
    let err = merge_pileups_bytes(BATCH_1, MISMATCH_ENSEMBL, &Config::default(), &lim).unwrap_err();
    assert!(matches!(err, Error::ChromNamingMismatch { .. }));
    assert_eq!(err.kind_name(), "chrom_naming_mismatch");

    let ignored = merge_pileups_bytes(
        BATCH_1,
        MISMATCH_ENSEMBL,
        &Config {
            chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
            ..Config::default()
        },
        &lim,
    )
    .unwrap();
    assert!(!ignored.is_empty());
}

#[test]
fn parse_config_covers_all_fields_and_round_half_to_even_helper() {
    let parsed = parse_config(
        br#"{
            "minValidCov": 5,
            "chromMismatchPolicy": "ignore",
            "duplicateSitePolicy": "sum",
            "chromOrder": "first_seen"
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.min_valid_cov, 5);
    assert_eq!(parsed.chrom_mismatch_policy, ChromMismatchPolicy::Ignore);
    assert_eq!(parsed.duplicate_site_policy, DuplicateSitePolicy::Sum);
    assert_eq!(parsed.chrom_order, ChromOrder::FirstSeen);
    assert_eq!(ChromMismatchPolicy::Reject.as_str(), "reject");
    assert_eq!(DuplicateSitePolicy::Reject.as_str(), "reject");
    assert_eq!(ChromOrder::Lexicographic.as_str(), "lexicographic");

    // Round-half-to-even check
    assert_eq!(format_fraction_6(1, 2_000_000), "0.000000");
    assert_eq!(format_fraction_6(3, 2_000_000), "0.000002");
    assert_eq!(format_fraction_6(2, 3), "0.666667");

    for bad in [
        &b"{\"minValidCov\":0}"[..],
        &b"{\"chromMismatchPolicy\":\"warn\"}"[..],
        &b"{\"duplicateSitePolicy\":\"drop\"}"[..],
        &b"{\"chromOrder\":\"numeric\"}"[..],
        &b"{\"unknown\":1}"[..],
        &b"{\"minValidCov\":1,\"minValidCov\":2}"[..],
        &b"{} trailing"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(err.is_config());
        assert_eq!(err.kind_name(), "invalid_config");
        assert_eq!(err.exit_code(), 3);
    }
}

#[test]
fn error_kinds_cover_all_row_validation_compressed_limits_overflow_and_io() {
    let cfg = Config::default();
    let lim = Limits::default();

    // Invalid programmatic config (min_valid_cov = 0)
    let err = merge_pileups_bytes(
        b"",
        b"",
        &Config {
            min_valid_cov: 0,
            ..cfg
        },
        &lim,
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_config");

    // Compressed input
    let err = merge_pileups_bytes(b"\x1f\x8b\x08\x00\x00\x00", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "compressed_input");

    // Invalid UTF-8
    let err = merge_pileups_bytes(b"\xff\xfe\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_utf8");

    // Empty line
    let err = merge_pileups_bytes(b"\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "empty_line");

    // Malformed row (wrong column count)
    let err = merge_pileups_bytes(b"chr1\t10\t11\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "malformed_row");

    // Invalid chrom (empty)
    let err =
        merge_pileups_bytes(b"\t10\t11\t1.000000\t1\t1\t0\t+\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_chrom");

    // Invalid coord (end != start + 1)
    let err =
        merge_pileups_bytes(b"chr1\t10\t15\t1.000000\t1\t1\t0\t+\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_coord");

    // Invalid fraction
    let err =
        merge_pileups_bytes(b"chr1\t10\t11\tnotfrac\t1\t1\t0\t+\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_fraction");

    // Invalid count
    let err =
        merge_pileups_bytes(b"chr1\t10\t11\t1.000000\tx\t1\t0\t+\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_count");

    // Inconsistent counts (mod + unmod != valid_cov)
    let err =
        merge_pileups_bytes(b"chr1\t10\t11\t0.500000\t5\t1\t1\t+\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "inconsistent_counts");

    // Invalid strand
    let err =
        merge_pileups_bytes(b"chr1\t10\t11\t1.000000\t1\t1\t0\t?\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_strand");

    // Overflow when summing u64::MAX counts across left and right
    let huge = format!("chr1\t10\t11\t1.000000\t{}\t{}\t0\t+\n", u64::MAX, u64::MAX);
    let err = merge_pileups_bytes(huge.as_bytes(), huge.as_bytes(), &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "overflow");
    assert!(err.is_limit());

    // Limits: max_line_bytes, max_records, max_sites
    let err = merge_pileups_bytes(BATCH_1, BATCH_2, &cfg, &Limits::new(8, 100, 100)).unwrap_err();
    assert_eq!(err.kind_name(), "line_too_long");
    assert!(err.is_limit());

    let err = merge_pileups_bytes(BATCH_1, BATCH_2, &cfg, &Limits::new(4096, 1, 100)).unwrap_err();
    assert_eq!(err.kind_name(), "too_many_records");
    assert!(err.is_limit());

    let err = merge_pileups_bytes(BATCH_1, BATCH_2, &cfg, &Limits::new(4096, 100, 1)).unwrap_err();
    assert_eq!(err.kind_name(), "too_many_sites");
    assert!(err.is_limit());

    // Writer I/O error
    let err = merge_pileups(
        OneByteReader::new(BATCH_1),
        OneByteReader::new(BATCH_2),
        FailingWriter,
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "io_error");
    assert_eq!(err.exit_code(), 1);
}

#[test]
fn chunk_boundary_invariance_one_byte_reader_and_push_stream() {
    let cfg = Config::default();
    let lim = Limits::default();

    // 1. One-byte readers on both ports
    let mut out_1b = Vec::new();
    merge_pileups(
        OneByteReader::new(BATCH_1),
        OneByteReader::new(BATCH_2),
        &mut out_1b,
        &cfg,
        &lim,
    )
    .unwrap();
    assert_eq!(out_1b, EXPECTED_MERGED);

    // 2. Push stream fed 1 byte at a time (including CRLF without trailing newline)
    let crlf_b2: Vec<u8> = BATCH_2
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(b"\r\n".as_slice());
    let mut stream = ModPileupMergeStream::new(cfg, lim);
    for b in BATCH_1.chunks(1) {
        stream.push_left(b).unwrap();
    }
    stream.end_left().unwrap();
    for b in crlf_b2.chunks(1) {
        stream.push_right(b).unwrap();
    }
    stream.end_right().unwrap();
    let streamed = stream.finish().unwrap();
    assert_eq!(streamed, EXPECTED_MERGED);
}
