use std::io::{BufReader, Cursor};

use moonwater_gffio::{
    get_gff3_attribute, get_gtf_attribute, percent_decode_gff3, ErrorKind, Format, GffReader,
    GffRecord, Limits, Phase, Strand,
};

#[test]
fn parses_gff3_with_directives_crlf_and_fasta_cutoff() {
    let data = concat!(
        "##gff-version 3\r\n",
        "##sequence-region chr1 1 1000\r\n",
        "\r\n",
        "# comment\r\n",
        "chr1\tRefSeq\tgene\t10\t10\t.\t+\t.\tID=g1;Name=Gene%20One%3Balpha;\r\n",
        "chr1\tRefSeq\tCDS\t15\t45\t1.5e-2\t-\t0\tID=cds1;Parent=g1\r\n",
        "###\r\n",
        "chr2\tpred\texon\t100\t200\t-3.5\t?\t.\t.\r\n",
        "##FASTA\r\n",
        ">chr1\r\n",
        "ACGTACGT\r\n",
        "NOT A VALID 9-COL LINE AFTER FASTA\r\n",
    );

    let mut reader = GffReader::new(data.as_bytes(), Format::Gff3);
    let mut rec = GffRecord::default();

    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.seqid, "chr1");
    assert_eq!(rec.source, "RefSeq");
    assert_eq!(rec.feature_type, "gene");
    assert_eq!(rec.start, 10);
    assert_eq!(rec.end, 10);
    assert_eq!(rec.len(), 1);
    assert_eq!(rec.bed_start(), 9);
    assert_eq!(rec.bed_end(), 10);
    assert_eq!(rec.score, ".");
    assert_eq!(rec.strand, Strand::Plus);
    assert_eq!(rec.phase, Phase::None);
    assert_eq!(rec.attribute("ID").as_deref(), Some("g1"));
    assert_eq!(rec.attribute("Name").as_deref(), Some("Gene One;alpha"));
    assert_eq!(rec.attribute("Missing"), None);

    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.feature_type, "CDS");
    assert_eq!(rec.len(), 31);
    assert_eq!(rec.score, "1.5e-2");
    assert_eq!(rec.strand, Strand::Minus);
    assert_eq!(rec.phase, Phase::Zero);
    assert_eq!(rec.attribute("Parent").as_deref(), Some("g1"));

    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.seqid, "chr2");
    assert_eq!(rec.score, "-3.5");
    assert_eq!(rec.strand, Strand::Unknown);
    assert_eq!(rec.strand.as_bed6_str(), ".");
    assert_eq!(rec.attribute("ID"), None);

    assert!(!reader.read_record(&mut rec).unwrap());
    assert!(reader.stopped_at_fasta());
    // Subsequent reads stay cleanly at EOF.
    assert!(!reader.read_record(&mut rec).unwrap());
    assert_eq!(reader.records_read(), 3);
    assert_eq!(reader.blank_lines_skipped(), 1);
}

#[test]
fn parses_gtf_quoted_and_unquoted_attributes() {
    let data = concat!(
        "#!genome-build GRCh38\n",
        "chr1\tHAVANA\texon\t101\t250\t.\t+\t.\tgene_id \"ENSG0001\"; transcript_id \"ENST0001\"; exon_number 1; note \"semi;colon\";\n",
        "chr1\tHAVANA\tCDS\t120\t220\t42.0\t-\t2\tgene_id \"ENSG0001\"; exon_number 2\n",
        "##FASTA\n",
        "chr2\tHAVANA\tgene\t1\t50\t0\t.\t.\tgene_id \"ENSG0002\";\n",
    );

    let mut reader = GffReader::new(data.as_bytes(), Format::Gtf);
    let mut rec = GffRecord::default();

    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.attribute("gene_id").as_deref(), Some("ENSG0001"));
    assert_eq!(rec.attribute("transcript_id").as_deref(), Some("ENST0001"));
    assert_eq!(rec.attribute("exon_number").as_deref(), Some("1"));
    assert_eq!(rec.attribute("note").as_deref(), Some("semi;colon"));
    assert_eq!(rec.attribute("missing"), None);

    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.phase, Phase::Two);
    assert_eq!(rec.attribute("exon_number").as_deref(), Some("2"));

    // In GTF mode, `##FASTA` is just a comment line, NOT a FASTA cutoff.
    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.seqid, "chr2");
    assert_eq!(rec.attribute("gene_id").as_deref(), Some("ENSG0002"));
    assert!(!reader.stopped_at_fasta());
    assert!(!reader.read_record(&mut rec).unwrap());
}

#[test]
fn chunk_invariance_with_1_byte_bufreader() {
    let data = b"##gff-version 3\nchr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=a\nchr2\tsrc\texon\t5\t15\t100\t-\t1\tID=b\n";
    let mut r_full = GffReader::new(&data[..], Format::Gff3);
    let mut r_one = GffReader::new(BufReader::with_capacity(1, Cursor::new(data)), Format::Gff3);
    let mut a = GffRecord::default();
    let mut b = GffRecord::default();
    loop {
        let ha = r_full.read_record(&mut a).unwrap();
        let hb = r_one.read_record(&mut b).unwrap();
        assert_eq!(ha, hb);
        if !ha {
            break;
        }
        assert_eq!(a, b);
    }
}

#[test]
fn rejects_compressed_signatures() {
    for sig in [
        &[0x1f, 0x8b, 0x08, 0x00][..],
        b"BZh91AY",
        &[0x28, 0xb5, 0x2f, 0xfd, 0x00],
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00],
    ] {
        let mut reader = GffReader::new(sig, Format::Gff3);
        let mut rec = GffRecord::default();
        let err = reader.read_record(&mut rec).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::CompressedInput);
        assert_eq!(err.line(), Some(1));
        // After error, subsequent reads return AfterError.
        assert_eq!(
            reader.read_record(&mut rec).unwrap_err().kind(),
            ErrorKind::AfterError
        );
    }
}

#[test]
fn rejects_malformed_columns_and_fields() {
    let cases: &[(&[u8], ErrorKind)] = &[
        (
            b"chr1\tsrc\tgene\t1\t10\t.\t+\t.\n",
            ErrorKind::TooFewFields { found: 8 },
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=1\textra\n",
            ErrorKind::TooManyFields { found: 10 },
        ),
        (
            b"chr 1\tsrc\tgene\t1\t10\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidSeqid,
        ),
        (
            b"\tsrc\tgene\t1\t10\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidSeqid,
        ),
        (
            b"chr1\t\tgene\t1\t10\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidSource,
        ),
        (
            b"chr1\tsrc\t\t1\t10\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidFeatureType,
        ),
        (
            b"chr1\tsrc\tgene\t-1\t10\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidStart,
        ),
        (
            b"chr1\tsrc\tgene\t1\tabc\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidEnd,
        ),
        (
            b"chr1\tsrc\tgene\t0\t10\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidInterval { start: 0, end: 10 },
        ),
        (
            b"chr1\tsrc\tgene\t20\t10\t.\t+\t.\tID=1\n",
            ErrorKind::InvalidInterval { start: 20, end: 10 },
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\tNaN\t+\t.\tID=1\n",
            ErrorKind::InvalidScore,
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\tinf\t+\t.\tID=1\n",
            ErrorKind::InvalidScore,
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\t1e400\t+\t.\tID=1\n",
            ErrorKind::InvalidScore,
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\t\t+\t.\tID=1\n",
            ErrorKind::InvalidScore,
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\t.\t*\t.\tID=1\n",
            ErrorKind::InvalidStrand,
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\t.\t+\t3\tID=1\n",
            ErrorKind::InvalidPhase,
        ),
        (
            b"chr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=\xff\n",
            ErrorKind::InvalidAttributes,
        ),
    ];

    for (input, expected) in cases {
        let mut reader = GffReader::new(*input, Format::Gff3);
        let mut rec = GffRecord::default();
        let err = reader.read_record(&mut rec).unwrap_err();
        assert_eq!(err.kind(), *expected, "for input {:?}", input);
        assert!(!err.is_limit());
    }
}

#[test]
fn enforces_line_and_record_limits() {
    let data = b"chr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=1\nchr1\tsrc\texon\t1\t5\t.\t+\t.\tID=2\n";
    let mut r_line = GffReader::with_limits(&data[..], Format::Gff3, Limits::new(10, 100));
    let mut rec = GffRecord::default();
    let err = r_line.read_record(&mut rec).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::LineTooLong { limit: 10 });
    assert!(err.is_limit());

    let mut r_rec = GffReader::with_limits(&data[..], Format::Gff3, Limits::new(1024, 1));
    assert!(r_rec.read_record(&mut rec).unwrap());
    let err = r_rec.read_record(&mut rec).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TooManyRecords { limit: 1 });
    assert!(err.is_limit());
}

#[test]
fn attribute_helpers_edge_cases() {
    assert_eq!(percent_decode_gff3("a%20b%2Fc%ZZ%2"), "a b/c%ZZ%2");
    assert_eq!(
        get_gff3_attribute("ID=g1;Name=a%3Bb;Note=ok;", "Name").as_deref(),
        Some("a;b")
    );
    assert_eq!(get_gff3_attribute("ID=g1", ""), None);
    assert_eq!(
        get_gtf_attribute("  gene_id \"G1\";  transcript_id T1 ; ", "transcript_id").as_deref(),
        Some("T1")
    );
    assert_eq!(get_gtf_attribute(".", "gene_id"), None);
}
