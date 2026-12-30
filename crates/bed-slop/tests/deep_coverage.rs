#![forbid(unsafe_code)]

use std::io::{self, BufReader, Cursor, Read, Write};

use moonwater_bed_slop::{
    parse_config, slop_intervals, ChromMismatchPolicy, Config, Error, Limits,
};

const INTERVALS_BED: &[u8] = include_bytes!("../fixtures/intervals.bed");
const GENOME_SIZES: &[u8] = include_bytes!("../fixtures/genome.chrom.sizes");
const BED3_INTERVALS: &[u8] = include_bytes!("../fixtures/bed3-intervals.bed");
const EXPECTED_BED3: &[u8] = include_bytes!("../fixtures/expected-bed3.bed");
const EXPECTED_UNSTRANDED: &[u8] = include_bytes!("../fixtures/expected-unstranded.bed");
const EXPECTED_STRAND_AWARE: &[u8] = include_bytes!("../fixtures/expected-strand-aware.bed");
const MISMATCH_INTERVALS: &[u8] = include_bytes!("../fixtures/mismatch-intervals.bed");
const OOB_INTERVALS: &[u8] = include_bytes!("../fixtures/oob-intervals.bed");
const INVALID_STRAND: &[u8] = include_bytes!("../fixtures/invalid-strand.bed");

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
fn empty_intervals_with_valid_genome_emits_zero_records() {
    let mut out = Vec::new();
    let rep = slop_intervals(
        Cursor::new(b""),
        Cursor::new(GENOME_SIZES),
        &mut out,
        &Config::new(100, 200, false, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(rep.intervals_read, 0);
    assert_eq!(rep.emitted_records, 0);
    assert!(rep.genome_chroms > 0);
    assert!(out.is_empty());
}

#[test]
fn unstranded_strand_aware_bed3_and_clamping_boundaries() {
    // Clamping at 0 and chrom_size (u64::MAX saturating slop)
    let genome = b"chr1\t1000\n";
    let bed = b"chr1\t10\t990\tfeatA\t0\t+\nchr1\t10\t990\tfeatB\t0\t-\n";

    let mut out_clamp = Vec::new();
    let rep = slop_intervals(
        Cursor::new(bed),
        Cursor::new(genome),
        &mut out_clamp,
        &Config::new(u64::MAX, u64::MAX, false, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(rep.emitted_records, 2);
    assert_eq!(
        std::str::from_utf8(&out_clamp).unwrap(),
        "chr1\t0\t1000\tfeatA\t0\t+\nchr1\t0\t1000\tfeatB\t0\t-\n"
    );

    // Asymmetric strand-aware swaps left/right on minus strand
    let mut out_strand = Vec::new();
    slop_intervals(
        Cursor::new(bed),
        Cursor::new(genome),
        &mut out_strand,
        &Config::new(5, 8, true, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&out_strand).unwrap(),
        "chr1\t5\t998\tfeatA\t0\t+\nchr1\t2\t995\tfeatB\t0\t-\n"
    );

    // Zero slop is exact identity on BED3
    let mut out_id = Vec::new();
    slop_intervals(
        Cursor::new(BED3_INTERVALS),
        Cursor::new(GENOME_SIZES),
        &mut out_id,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_id, BED3_INTERVALS);
}

#[test]
fn parse_config_covers_all_fields_and_rejects_invalid_inputs() {
    let parsed = parse_config(
        br#"{
            "left": 50,
            "right": 150,
            "strandAware": true,
            "chromMismatchPolicy": "ignore"
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.left, 50);
    assert_eq!(parsed.right, 150);
    assert!(parsed.strand_aware);
    assert_eq!(parsed.chrom_mismatch_policy, ChromMismatchPolicy::Ignore);
    assert_eq!(ChromMismatchPolicy::Reject.as_str(), "reject");
    assert_eq!(ChromMismatchPolicy::Ignore.as_str(), "ignore");
    assert!(ChromMismatchPolicy::parse("bad").is_err());

    assert_eq!(parse_config(b"{}").unwrap(), Config::default());

    for bad in [
        &b"{\"left\":-1}"[..],
        &b"{\"right\":\"10\"}"[..],
        &b"{\"strandAware\":1}"[..],
        &b"{\"chromMismatchPolicy\":\"warn\"}"[..],
        &b"{\"unknown\":true}"[..],
        &b"{\"left\":1,\"left\":2}"[..],
        &b"{} trailing"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert!(!err.is_limit());
    }
}

#[test]
fn error_kinds_mismatch_unknown_chrom_oob_invalid_strand_bed_genome_and_io() {
    let cfg = Config::new(10, 20, false, ChromMismatchPolicy::Reject);
    let lim = Limits::default();

    // ChromNamingMismatch under Reject
    let err = slop_intervals(
        Cursor::new(MISMATCH_INTERVALS),
        Cursor::new(GENOME_SIZES),
        &mut Vec::new(),
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert!(matches!(err, Error::ChromNamingMismatch { .. }));
    assert!(!err.is_limit());

    // Under Ignore, missing chrom fails with UnknownChrom
    let err = slop_intervals(
        Cursor::new(MISMATCH_INTERVALS),
        Cursor::new(GENOME_SIZES),
        &mut Vec::new(),
        &Config::new(10, 20, false, ChromMismatchPolicy::Ignore),
        &lim,
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnknownChrom { .. }));

    // CoordinateOutOfBounds
    let err = slop_intervals(
        Cursor::new(OOB_INTERVALS),
        Cursor::new(GENOME_SIZES),
        &mut Vec::new(),
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert!(matches!(err, Error::CoordinateOutOfBounds { .. }));

    // InvalidStrand (both wrong strand symbol and BED3 under strand_aware=true)
    for bad_strand in [INVALID_STRAND, BED3_INTERVALS] {
        let err = slop_intervals(
            Cursor::new(bad_strand),
            Cursor::new(GENOME_SIZES),
            &mut Vec::new(),
            &Config::new(10, 20, true, ChromMismatchPolicy::Reject),
            &lim,
        )
        .unwrap_err();
        assert!(matches!(err, Error::InvalidStrand { .. }));
    }

    // Malformed genome table
    let err = slop_intervals(
        Cursor::new(BED3_INTERVALS),
        Cursor::new(b"chr1\tnotanumber\n"),
        &mut Vec::new(),
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Genome(_)));

    // Malformed BED intervals
    let err = slop_intervals(
        Cursor::new(b"chr1\t50\t10\n"),
        Cursor::new(GENOME_SIZES),
        &mut Vec::new(),
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::BedIo {
            port: "intervals",
            ..
        }
    ));

    // Writer write failure maps to BedIo on port `slopped`
    let err = slop_intervals(
        Cursor::new(INTERVALS_BED),
        Cursor::new(GENOME_SIZES),
        FailingWriter,
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::BedIo {
            port: "slopped",
            ..
        }
    ));

    // Writer flush failure maps to Error::Io
    struct FailingFlushWriter;
    impl Write for FailingFlushWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "flush failed"))
        }
    }
    let err = slop_intervals(
        Cursor::new(INTERVALS_BED),
        Cursor::new(GENOME_SIZES),
        FailingFlushWriter,
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Io(_)));
}

#[test]
fn execution_limits_and_one_byte_chunk_boundary_invariance() {
    // Limit breach on max_line_bytes
    let err = slop_intervals(
        Cursor::new(INTERVALS_BED),
        Cursor::new(GENOME_SIZES),
        &mut Vec::new(),
        &Config::default(),
        &Limits::new(8, 100),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Limit breach on max_records (intervals)
    let err = slop_intervals(
        Cursor::new(INTERVALS_BED),
        Cursor::new(GENOME_SIZES),
        &mut Vec::new(),
        &Config::default(),
        &Limits::new(1024, 1),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // One-byte buffered readers on both intervals and genome match fixture goldens
    let mut out_unstranded = Vec::new();
    slop_intervals(
        BufReader::with_capacity(1, OneByteReader::new(INTERVALS_BED)),
        BufReader::with_capacity(1, OneByteReader::new(GENOME_SIZES)),
        &mut out_unstranded,
        &Config::new(5, 10, false, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_unstranded, EXPECTED_UNSTRANDED);

    let mut out_stranded = Vec::new();
    slop_intervals(
        BufReader::with_capacity(1, OneByteReader::new(INTERVALS_BED)),
        BufReader::with_capacity(1, OneByteReader::new(GENOME_SIZES)),
        &mut out_stranded,
        &Config::new(5, 10, true, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_stranded, EXPECTED_STRAND_AWARE);

    let mut out_bed3 = Vec::new();
    slop_intervals(
        BufReader::with_capacity(1, OneByteReader::new(BED3_INTERVALS)),
        BufReader::with_capacity(1, OneByteReader::new(GENOME_SIZES)),
        &mut out_bed3,
        &Config::new(15, 10, false, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_bed3, EXPECTED_BED3);
}
