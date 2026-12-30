#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use moonwater_bed_liftover::{
    liftover_intervals, liftover_intervals_bytes, parse_config, BedLiftoverStream,
    ChromMismatchPolicy, Config, Error, Limits, MinMatch, MultipleMatchPolicy, UnmappedPolicy,
};

const CHAIN: &[u8] = include_bytes!("../fixtures/hg19-to-hg38.chain");
const PANEL_BED: &[u8] = include_bytes!("../fixtures/panel-hg19.bed");
const MISMATCH_BED: &[u8] = include_bytes!("../fixtures/mismatch-ensembl.bed");
const EXPECTED_DEFAULT: &[u8] = include_bytes!("../fixtures/expected-default.bed");
const EXPECTED_MINMATCH60: &[u8] = include_bytes!("../fixtures/expected-minmatch60.bed");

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
fn empty_chains_and_empty_intervals_behave_cleanly() {
    let cfg = Config::default();
    let lim = Limits::default();

    // Empty intervals with valid chain -> empty output
    assert!(liftover_intervals_bytes(CHAIN, b"", &cfg, &lim)
        .unwrap()
        .is_empty());

    // Empty chain with empty intervals -> empty output
    assert!(liftover_intervals_bytes(b"", b"", &cfg, &lim)
        .unwrap()
        .is_empty());

    // Empty chain with non-empty intervals: Drop -> empty; Reject -> UnmappedInterval
    assert!(liftover_intervals_bytes(b"", PANEL_BED, &cfg, &lim)
        .unwrap()
        .is_empty());
    let err = liftover_intervals_bytes(
        b"",
        PANEL_BED,
        &Config {
            unmapped_policy: UnmappedPolicy::Reject,
            ..cfg
        },
        &lim,
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnmappedInterval { .. }));
    assert_eq!(err.kind_name(), "unmapped_interval");
}

#[test]
fn all_config_policies_min_match_preserve_extra_ambiguous_and_chrom_mismatch() {
    let lim = Limits::default();

    // Default & minMatch=0.60 match fixture goldens
    assert_eq!(
        liftover_intervals_bytes(CHAIN, PANEL_BED, &Config::default(), &lim).unwrap(),
        EXPECTED_DEFAULT
    );
    assert_eq!(
        liftover_intervals_bytes(
            CHAIN,
            PANEL_BED,
            &Config {
                min_match: MinMatch::parse("0.60").unwrap(),
                ..Config::default()
            },
            &lim
        )
        .unwrap(),
        EXPECTED_MINMATCH60
    );

    // preserve_extra_columns = false emits strict BED3
    let bed3 = liftover_intervals_bytes(
        CHAIN,
        PANEL_BED,
        &Config {
            preserve_extra_columns: false,
            ..Config::default()
        },
        &lim,
    )
    .unwrap();
    for line in std::str::from_utf8(&bed3).unwrap().lines() {
        assert_eq!(line.split('\t').count(), 3);
    }

    // Multiple overlapping chains: HighestChainScore picks chain score 9000 over 5000; RejectAmbiguous errors
    let two_chains = b"\
chain 5000 chr1 1000 + 0 500 chr1 1000 + 100 600 1
500

chain 9000 chr1 1000 + 0 500 chr2 1000 + 200 700 2
500
";
    let bed = b"chr1\t10\t110\tp1\t0\t+\n";
    let best = liftover_intervals_bytes(two_chains, bed, &Config::default(), &lim).unwrap();
    assert_eq!(
        std::str::from_utf8(&best).unwrap(),
        "chr2\t210\t310\tp1\t0\t+\n"
    );

    let err = liftover_intervals_bytes(
        two_chains,
        bed,
        &Config {
            multiple_match_policy: MultipleMatchPolicy::RejectAmbiguous,
            ..Config::default()
        },
        &lim,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::AmbiguousLiftover {
            matching_chains: 2,
            ..
        }
    ));
    assert_eq!(err.kind_name(), "ambiguous_liftover");

    // ChromMismatchPolicy::Reject vs Ignore on Ensembl vs UCSC mismatch fixture
    let err = liftover_intervals_bytes(CHAIN, MISMATCH_BED, &Config::default(), &lim).unwrap_err();
    assert!(matches!(err, Error::ChromNamingMismatch { .. }));
    assert_eq!(err.kind_name(), "chrom_naming_mismatch");

    let ignored = liftover_intervals_bytes(
        CHAIN,
        MISMATCH_BED,
        &Config {
            chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
            ..Config::default()
        },
        &lim,
    )
    .unwrap();
    assert!(ignored.is_empty());
}

#[test]
fn reverse_strand_chain_flips_bed6_strand_and_coordinates() {
    // Source chr1 [100, 200) (+) -> Target chr1 (-) qSize=1000, qStart=100, qEnd=200 => forward target [800, 900)
    let rev_chain = b"chain 10000 chr1 1000 + 100 200 chr1 1000 - 100 200 1\n100\n";
    let bed = b"chr1\t110\t130\tf1\t0\t+\nchr1\t110\t130\tf2\t0\t-\n";
    let out =
        liftover_intervals_bytes(rev_chain, bed, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t870\t890\tf1\t0\t-\nchr1\t870\t890\tf2\t0\t+\n"
    );
}

#[test]
fn parse_config_covers_all_fields_and_rejects_invalid_inputs() {
    let parsed = parse_config(
        br#"{
            "minMatch": "0.85",
            "unmappedPolicy": "reject",
            "multipleMatchPolicy": "reject_ambiguous",
            "chromMismatchPolicy": "ignore",
            "preserveExtraColumns": false
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.min_match, MinMatch { num: 85, den: 100 });
    assert_eq!(parsed.unmapped_policy, UnmappedPolicy::Reject);
    assert_eq!(
        parsed.multiple_match_policy,
        MultipleMatchPolicy::RejectAmbiguous
    );
    assert_eq!(parsed.chrom_mismatch_policy, ChromMismatchPolicy::Ignore);
    assert!(!parsed.preserve_extra_columns);

    assert_eq!(UnmappedPolicy::Drop.as_str(), "drop");
    assert_eq!(
        MultipleMatchPolicy::HighestChainScore.as_str(),
        "highest_chain_score"
    );
    assert_eq!(ChromMismatchPolicy::Reject.as_str(), "reject");
    assert!(!MinMatch::DEFAULT.satisfied_by(0, 10));
    assert!(MinMatch::parse("1").unwrap().satisfied_by(10, 10));

    for bad in [
        &b"{\"minMatch\":\"0\"}"[..],
        &b"{\"minMatch\":\"1.01\"}"[..],
        &b"{\"minMatch\":\"-0.5\"}"[..],
        &b"{\"minMatch\":\"0.1234567890\"}"[..],
        &b"{\"minMatch\":\"abc\"}"[..],
        &b"{\"unmappedPolicy\":\"warn\"}"[..],
        &b"{\"multipleMatchPolicy\":\"all\"}"[..],
        &b"{\"chromMismatchPolicy\":\"warn\"}"[..],
        &b"{\"preserveExtraColumns\":1}"[..],
        &b"{\"unknown\":true}"[..],
        &b"{\"minMatch\":\"0.5\",\"minMatch\":\"0.6\"}"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(err.is_config());
        assert_eq!(err.kind_name(), "invalid_config");
    }
}

#[test]
fn error_kinds_chain_syntax_compressed_utf8_limits_and_io() {
    let cfg = Config::default();
    let lim = Limits::default();

    // Compressed gzip input on chains and on intervals
    let err_c = liftover_intervals_bytes(b"\x1f\x8b\x08\x00\x00\x00", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err_c.kind_name(), "compressed_input");
    let err_i =
        liftover_intervals_bytes(CHAIN, b"\x1f\x8b\x08\x00\x00\x00", &cfg, &lim).unwrap_err();
    assert_eq!(err_i.kind_name(), "compressed_input");

    // Invalid UTF-8 in chain
    let err = liftover_intervals_bytes(b"chain \xff\xfe\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_utf8");

    // Malformed chain header
    let err = liftover_intervals_bytes(b"chain too short\n", b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "malformed_chain_header");

    // Malformed chain block
    let bad_block = b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1\nnot_a_number\n";
    let err = liftover_intervals_bytes(bad_block, b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "malformed_chain_block");

    // Chain coordinate mismatch (block size != header span)
    let bad_span = b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n50\n";
    let err = liftover_intervals_bytes(bad_span, b"", &cfg, &lim).unwrap_err();
    assert_eq!(err.kind_name(), "chain_coord_mismatch");

    // Limits: max_line_bytes, max_chains, max_chain_blocks, max_records
    let err = liftover_intervals_bytes(CHAIN, PANEL_BED, &cfg, &Limits::new(8, 100, 100, 100))
        .unwrap_err();
    assert!(err.is_limit());
    assert_eq!(err.kind_name(), "line_too_long");

    let err = liftover_intervals_bytes(CHAIN, PANEL_BED, &cfg, &Limits::new(4096, 100, 1, 100))
        .unwrap_err();
    assert!(err.is_limit());
    assert_eq!(err.kind_name(), "too_many_chains");

    let err = liftover_intervals_bytes(CHAIN, PANEL_BED, &cfg, &Limits::new(4096, 100, 100, 1))
        .unwrap_err();
    assert!(err.is_limit());
    assert_eq!(err.kind_name(), "too_many_chain_blocks");

    let err = liftover_intervals_bytes(CHAIN, PANEL_BED, &cfg, &Limits::new(4096, 1, 100, 100))
        .unwrap_err();
    assert!(err.is_limit());

    // Writer I/O error
    let err = liftover_intervals(
        OneByteReader::new(CHAIN),
        OneByteReader::new(PANEL_BED),
        FailingWriter,
        &cfg,
        &lim,
    )
    .unwrap_err();
    assert!(err.is_io());
}

#[test]
fn chunk_boundary_invariance_one_byte_reader_and_push_stream_state_machine() {
    let cfg = Config::default();
    let lim = Limits::default();

    // 1. One-byte readers on both chains and intervals
    let mut out_1b = Vec::new();
    liftover_intervals(
        OneByteReader::new(CHAIN),
        OneByteReader::new(PANEL_BED),
        &mut out_1b,
        &cfg,
        &lim,
    )
    .unwrap();
    assert_eq!(out_1b, EXPECTED_DEFAULT);

    // 2. Push stream fed 1 byte at a time (including CRLF without trailing newline)
    let crlf_panel: Vec<u8> = PANEL_BED
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(b"\r\n".as_slice());
    let mut stream = BedLiftoverStream::new(cfg, lim);
    let mut out_stream = Vec::new();
    for b in CHAIN.chunks(1) {
        stream.push_chains(b).unwrap();
    }
    stream.end_chains().unwrap();
    for b in crlf_panel.chunks(1) {
        stream.push_intervals(b, &mut out_stream).unwrap();
    }
    stream.end_intervals(&mut out_stream).unwrap();
    stream.finish(&mut out_stream).unwrap();
    assert_eq!(out_stream, EXPECTED_DEFAULT);

    // 3. Out-of-order push stream calls rejected
    let mut s = BedLiftoverStream::new(cfg, lim);
    let mut dummy = Vec::new();
    assert!(s.push_intervals(b"x", &mut dummy).unwrap_err().is_config());
    assert!(s.end_intervals(&mut dummy).unwrap_err().is_config());
    s.end_chains().unwrap();
    assert!(s.push_chains(b"x").unwrap_err().is_config());
    s.end_intervals(&mut dummy).unwrap();
    assert!(s.push_intervals(b"x", &mut dummy).unwrap_err().is_config());
}
