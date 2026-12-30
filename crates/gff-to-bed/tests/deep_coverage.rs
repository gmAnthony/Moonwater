#![forbid(unsafe_code)]

use std::io::{self, BufReader, Cursor, Read, Write};

use moonwater_gff_to_bed::{gff_to_bed, parse_config, Config, Error, Format, Limits};

const SAMPLE_GFF3: &[u8] = include_bytes!("../fixtures/sample.gff3");
const SAMPLE_GTF: &[u8] = include_bytes!("../fixtures/sample.gtf");
const EXPECTED_GFF3_BED6: &[u8] = include_bytes!("../fixtures/expected-gff3-bed6.bed");
const EXPECTED_GFF3_EXONS_BED3: &[u8] = include_bytes!("../fixtures/expected-gff3-exons-bed3.bed");
const EXPECTED_GTF_EXONS_BED6: &[u8] = include_bytes!("../fixtures/expected-gtf-exons-bed6.bed");
const MALFORMED_INVERTED: &[u8] = include_bytes!("../fixtures/malformed-inverted.gff3");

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
fn empty_and_comment_only_inputs_emit_zero_records() {
    for input in [
        &b""[..],
        b"##gff-version 3\n# comment\n##FASTA\n>chr1\nACGT\n",
    ] {
        let mut out = Vec::new();
        let summary = gff_to_bed(
            Cursor::new(input),
            &mut out,
            &Config::new(Format::Gff3),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(summary.records_read, 0);
        assert_eq!(summary.records_written, 0);
        assert!(out.is_empty());
    }
}

#[test]
fn all_config_fields_feature_filter_bed3_bed6_name_attribute_and_score_fallback() {
    // Missing attribute, whitespace in attribute value, empty name_attribute, score '.' -> '0', strand '?' -> '.'
    let gff3 = b"\
##gff-version 3
chr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=g1;Name=has space
chr1\tsrc\texon\t5\t15\t42.5\t?\t.\tName=clean_name
";

    // Filter to non-existent featureType -> 2 read, 0 written
    let mut out_none = Vec::new();
    let sum_none = gff_to_bed(
        Cursor::new(gff3),
        &mut out_none,
        &Config {
            format: Format::Gff3,
            feature_type: "CDS".to_string(),
            bed_columns: 6,
            name_attribute: "ID".to_string(),
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(sum_none.records_read, 2);
    assert_eq!(sum_none.records_written, 0);
    assert!(out_none.is_empty());

    // name_attribute = "Name": row 1 has space -> falls back to ".", row 2 has "clean_name"; score '.' -> '0', '?' -> '.'
    let mut out_name = Vec::new();
    let sum_name = gff_to_bed(
        Cursor::new(gff3),
        &mut out_name,
        &Config {
            format: Format::Gff3,
            feature_type: String::new(),
            bed_columns: 6,
            name_attribute: "Name".to_string(),
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(sum_name.records_read, 2);
    assert_eq!(sum_name.records_written, 2);
    assert_eq!(
        std::str::from_utf8(&out_name).unwrap(),
        "chr1\t0\t10\t.\t0\t+\nchr1\t4\t15\tclean_name\t42.5\t.\n"
    );

    // Empty name_attribute emits "." for every row
    let mut out_empty_attr = Vec::new();
    gff_to_bed(
        Cursor::new(gff3),
        &mut out_empty_attr,
        &Config {
            format: Format::Gff3,
            feature_type: String::new(),
            bed_columns: 6,
            name_attribute: String::new(),
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&out_empty_attr).unwrap(),
        "chr1\t0\t10\t.\t0\t+\nchr1\t4\t15\t.\t42.5\t.\n"
    );
}

#[test]
fn parse_config_covers_all_fields_and_rejects_invalid_configs() {
    let parsed = parse_config(
        br#"{
            "format": "gtf",
            "featureType": "exon",
            "bedColumns": 3,
            "nameAttribute": "gene_id"
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.format, Format::Gtf);
    assert_eq!(parsed.feature_type, "exon");
    assert_eq!(parsed.bed_columns, 3);
    assert_eq!(parsed.name_attribute, "gene_id");

    // Defaults when only required `format` is provided
    let minimal = parse_config(br#"{"format":"gff3"}"#).unwrap();
    assert_eq!(minimal, Config::new(Format::Gff3));

    for bad in [
        &b"{}"[..],
        &b"{\"format\":\"bed\"}"[..],
        &b"{\"format\":\"gff3\",\"bedColumns\":4}"[..],
        &b"{\"format\":\"gff3\",\"bedColumns\":12}"[..],
        &b"{\"format\":\"gff3\",\"bedColumns\":\"6\"}"[..],
        &b"{\"format\":\"gff3\",\"format\":\"gtf\"}"[..],
        &b"{\"format\":\"gff3\",\"unknown\":true}"[..],
        &b"{\"format\":\"gff3\"} trailing"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert!(!err.is_limit());
    }
}

#[test]
fn error_kinds_malformed_gff_invalid_bed_columns_compressed_limits_and_io() {
    // Programmatic invalid bed_columns
    let err = gff_to_bed(
        Cursor::new(SAMPLE_GFF3),
        &mut Vec::new(),
        &Config {
            format: Format::Gff3,
            feature_type: String::new(),
            bed_columns: 5,
            name_attribute: "ID".to_string(),
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::InvalidConfig(_)));

    // Malformed inverted coordinates fixture
    let err = gff_to_bed(
        Cursor::new(MALFORMED_INVERTED),
        &mut Vec::new(),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::GffIo(_)));
    assert!(!err.is_limit());

    // Compressed gzip input rejected fail-closed
    let err = gff_to_bed(
        Cursor::new(b"\x1f\x8b\x08\x00\x00\x00\x00\x00"),
        &mut Vec::new(),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::GffIo(_)));

    // Writer I/O failure
    let err = gff_to_bed(
        Cursor::new(SAMPLE_GFF3),
        FailingWriter,
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Io(_)));

    // max_line_bytes limit
    let err = gff_to_bed(
        Cursor::new(SAMPLE_GFF3),
        &mut Vec::new(),
        &Config::new(Format::Gff3),
        &Limits::new(10, 100),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // max_records limit
    let err = gff_to_bed(
        Cursor::new(SAMPLE_GFF3),
        &mut Vec::new(),
        &Config::new(Format::Gff3),
        &Limits::new(1024, 1),
    )
    .unwrap_err();
    assert!(err.is_limit());
}

#[test]
fn chunk_boundary_invariance_one_byte_reader_and_crlf() {
    // 1. GFF3 -> BED6 via 1-byte BufReader matches golden
    let mut out_bed6 = Vec::new();
    gff_to_bed(
        BufReader::with_capacity(1, OneByteReader::new(SAMPLE_GFF3)),
        &mut out_bed6,
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_bed6, EXPECTED_GFF3_BED6);

    // 2. GFF3 exons -> BED3 via 1-byte BufReader matches golden
    let mut out_bed3 = Vec::new();
    gff_to_bed(
        BufReader::with_capacity(1, OneByteReader::new(SAMPLE_GFF3)),
        &mut out_bed3,
        &Config {
            format: Format::Gff3,
            feature_type: "exon".to_string(),
            bed_columns: 3,
            name_attribute: "ID".to_string(),
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_bed3, EXPECTED_GFF3_EXONS_BED3);

    // 3. GTF exons -> BED6 with CRLF and no trailing newline via 1-byte BufReader matches golden
    let crlf_gtf: Vec<u8> = SAMPLE_GTF
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(b"\r\n".as_slice());
    let mut out_gtf = Vec::new();
    gff_to_bed(
        BufReader::with_capacity(1, OneByteReader::new(&crlf_gtf)),
        &mut out_gtf,
        &Config {
            format: Format::Gtf,
            feature_type: "exon".to_string(),
            bed_columns: 6,
            name_attribute: "transcript_id".to_string(),
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_gtf, EXPECTED_GTF_EXONS_BED6);
}
