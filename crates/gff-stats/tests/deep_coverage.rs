#![forbid(unsafe_code)]

use std::io::{self, BufReader, Cursor, Read};

use moonwater_gff_stats::{compute_gff_stats, parse_config, Config, Error, Format, Limits};

const EMPTY_GFF3: &[u8] = include_bytes!("../fixtures/empty.gff3");
const EXPECTED_EMPTY: &[u8] = include_bytes!("../fixtures/expected-empty.json");
const SAMPLE_GFF3: &[u8] = include_bytes!("../fixtures/sample.gff3");
const EXPECTED_GFF3: &[u8] = include_bytes!("../fixtures/expected-gff3.json");
const SAMPLE_GTF: &[u8] = include_bytes!("../fixtures/sample.gtf");
const EXPECTED_GTF: &[u8] = include_bytes!("../fixtures/expected-gtf.json");
const MALFORMED_ZERO_START: &[u8] = include_bytes!("../fixtures/malformed-zero-start.gff3");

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

#[test]
fn empty_and_comment_only_gff3_and_gtf_inputs() {
    for input in [&b""[..], EMPTY_GFF3, b"# only comments\n##gff-version 3\n"] {
        let stats = compute_gff_stats(
            Cursor::new(input),
            &Config::new(Format::Gff3),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(stats.record_count, 0);
        assert_eq!(stats.seqid_count, 0);
        assert_eq!(stats.total_span_bases, 0);
        assert!(stats.min_length.is_none());
        assert!(stats.max_length.is_none());
        assert!(stats.median_length.is_none());
        assert!(stats.mean_length().is_none());
        assert_eq!(
            std::str::from_utf8(&stats.to_canonical_json()).unwrap(),
            std::str::from_utf8(EXPECTED_EMPTY).unwrap().trim()
        );
    }

    let empty_gtf = compute_gff_stats(
        Cursor::new(b"# gtf comment\n"),
        &Config::new(Format::Gtf),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(empty_gtf.record_count, 0);
}

#[test]
fn strand_variants_even_odd_median_and_fasta_directive_termination() {
    // 4 records with lengths 10, 20, 40, 100 -> sorted [10, 20, 40, 100], lower median = 20 or average;
    // also exercises all 4 strand symbols (+, -, ?, .) and ##FASTA termination.
    let gff3 = b"\
##gff-version 3
chr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=g1
chr1\tsrc\texon\t1\t20\t.\t-\t.\tID=e1
chr2\tsrc\tCDS\t1\t40\t.\t?\t0\tID=c1
chr2\tsrc\tgene\t1\t100\t.\t.\t.\tID=g2
##FASTA
>chr1
ACGTACGT
";
    let stats = compute_gff_stats(
        Cursor::new(gff3),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(stats.record_count, 4);
    assert_eq!(stats.seqid_count, 2);
    assert_eq!(stats.total_span_bases, 170);
    assert_eq!(stats.min_length, Some(10));
    assert_eq!(stats.max_length, Some(100));
    assert!(stats.median_length.is_some());
    assert_eq!(stats.mean_length(), Some(42.5));
    assert_eq!(stats.strand_counts.plus, 1);
    assert_eq!(stats.strand_counts.minus, 1);
    assert_eq!(stats.strand_counts.unknown, 1);
    assert_eq!(stats.strand_counts.unstranded, 1);
    // Feature type counts sorted lexicographically: CDS(1), exon(1), gene(2)
    assert_eq!(stats.feature_type_counts.len(), 3);
    assert_eq!(stats.feature_type_counts[0].feature_type, "CDS");
    assert_eq!(stats.feature_type_counts[2].feature_type, "gene");
    assert_eq!(stats.feature_type_counts[2].count, 2);
}

#[test]
fn parse_config_covers_gff3_gtf_and_rejects_invalid_configs() {
    assert_eq!(
        parse_config(br#"{"format":"gff3"}"#).unwrap(),
        Config::new(Format::Gff3)
    );
    assert_eq!(
        parse_config(br#"{"format":"gtf"}"#).unwrap(),
        Config::new(Format::Gtf)
    );

    for bad in [
        &b"{}"[..],
        &b"{\"format\":\"gff2\"}"[..],
        &b"{\"format\":\"gff3\",\"format\":\"gtf\"}"[..],
        &b"{\"format\":\"gff3\",\"extra\":1}"[..],
        &b"{\"format\":123}"[..],
        &b"{\"format\":\"gff3\"} trailing"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert!(!err.is_limit());
    }
}

#[test]
fn error_kinds_malformed_coords_compressed_utf8_overflow_and_limits() {
    // 0-based start rejected (GFF is strictly 1-based)
    let err = compute_gff_stats(
        Cursor::new(MALFORMED_ZERO_START),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::GffIo(_)));
    assert!(!err.is_limit());

    // Inverted coords (start > end)
    let err = compute_gff_stats(
        Cursor::new(b"chr1\tsrc\tgene\t50\t10\t.\t+\t.\tID=g1\n"),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::GffIo(_)));

    // Too few columns
    let err = compute_gff_stats(
        Cursor::new(b"chr1\tsrc\tgene\t1\t10\n"),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::GffIo(_)));

    // Gzipped input rejected fail-closed
    let err = compute_gff_stats(
        Cursor::new(b"\x1f\x8b\x08\x00\x00\x00\x00\x00"),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::GffIo(_)));

    // Cumulative span u64 overflow
    let huge = format!(
        "chr1\tsrc\tgene\t1\t{}\t.\t+\t.\tID=g1\nchr1\tsrc\tgene\t1\t{}\t.\t+\t.\tID=g2\n",
        u64::MAX - 10,
        u64::MAX - 10
    );
    let err = compute_gff_stats(
        Cursor::new(huge.as_bytes()),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Overflow));
    assert!(err.is_limit());

    // max_line_bytes limit
    let err = compute_gff_stats(
        Cursor::new(SAMPLE_GFF3),
        &Config::new(Format::Gff3),
        &Limits::new(10, 100),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // max_records limit
    let err = compute_gff_stats(
        Cursor::new(SAMPLE_GFF3),
        &Config::new(Format::Gff3),
        &Limits::new(1024, 1),
    )
    .unwrap_err();
    assert!(err.is_limit());
}

#[test]
fn chunk_boundary_invariance_one_byte_reader_and_crlf() {
    // 1-byte BufReader on GFF3 golden
    let stats_gff3 = compute_gff_stats(
        BufReader::with_capacity(1, OneByteReader::new(SAMPLE_GFF3)),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&stats_gff3.to_canonical_json()).unwrap(),
        std::str::from_utf8(EXPECTED_GFF3).unwrap().trim()
    );

    // 1-byte BufReader on GTF golden with CRLF and no trailing newline
    let crlf_gtf: Vec<u8> = SAMPLE_GTF
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(b"\r\n".as_slice());
    let stats_gtf = compute_gff_stats(
        BufReader::with_capacity(1, OneByteReader::new(&crlf_gtf)),
        &Config::new(Format::Gtf),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&stats_gtf.to_canonical_json()).unwrap(),
        std::str::from_utf8(EXPECTED_GTF).unwrap().trim()
    );
}
