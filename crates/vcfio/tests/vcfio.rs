use std::io::BufReader;

use moonwater_vcfio::{ErrorKind, Limits, VcfReader, VcfRecord};

#[test]
fn parses_sites_only_and_multi_sample_vcfs_with_crlf_and_one_byte_bufreader() {
    let sites_only = b"\r\n##fileformat=VCFv4.2\r\n\
                       ##source=moonwater-test\r\n\
                       #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n\
                       chr1\t10\trs1\tA\tG\t99.5\tPASS\tDP=42\r\n\
                       chr2\t250\t.\tAT\tA,ATG\t.\tLowQual\t.";

    let mut r1 = VcfReader::new(&sites_only[..]).unwrap();
    let mut r2 = VcfReader::new(BufReader::with_capacity(1, &sites_only[..])).unwrap();
    assert_eq!(r1.header(), r2.header());
    assert_eq!(r1.header().file_format, "VCFv4.2");
    assert_eq!(r1.header().meta_line_count, 2);
    assert_eq!(r1.header().column_count, 8);
    assert_eq!(r1.header().sample_count, 0);
    assert!(r1.header().samples.is_empty());

    let mut rec1 = VcfRecord::default();
    let mut rec2 = VcfRecord::default();
    let mut rows = Vec::new();
    loop {
        let a = r1.read_record(&mut rec1).unwrap();
        let b = r2.read_record(&mut rec2).unwrap();
        assert_eq!(a, b);
        if !a {
            break;
        }
        assert_eq!(rec1, rec2);
        rows.push(rec1.clone());
    }
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].chrom, "chr1");
    assert_eq!(rows[0].pos, 10);
    assert_eq!(rows[0].ref_allele, "A");
    assert_eq!(rows[0].alt_raw, "G");
    assert_eq!(rows[0].filter, "PASS");
    assert!(rows[0].is_pass());
    assert_eq!(rows[1].chrom, "chr2");
    assert_eq!(rows[1].pos, 250);
    assert_eq!(rows[1].alt_alleles().collect::<Vec<_>>(), vec!["A", "ATG"]);
    assert!(!rows[1].is_pass());
    assert_eq!(r1.records_read(), 2);
    assert_eq!(r1.lines_read(), 6);

    // Multi-sample VCF (11 columns: 8 fixed + FORMAT + 2 samples)
    let multi = b"##fileformat=VCFv4.3\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tNA12878\tNA12891\n\
                  chrX\t1\t.\tC\tT\t60\tPASS\t.\tGT\t0/1\t1/1\n";
    let mut rm = VcfReader::new(BufReader::with_capacity(1, &multi[..])).unwrap();
    assert_eq!(rm.header().file_format, "VCFv4.3");
    assert_eq!(rm.header().column_count, 11);
    assert_eq!(rm.header().sample_count, 2);
    assert_eq!(rm.header().samples, vec!["NA12878", "NA12891"]);
    assert!(rm.read_record(&mut rec1).unwrap());
    assert_eq!(rec1.chrom, "chrX");
    assert_eq!(rec1.pos, 1);
    assert!(!rm.read_record(&mut rec1).unwrap());

    // 9-column header with FORMAT and 0 samples is accepted (`sample_count == 0`).
    let nine_col = b"##fileformat=VCFv4.2\n\
                     #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\n\
                     chr1\t5\t.\tA\tC\t.\tPASS\t.\tGT\n";
    let mut r9 = VcfReader::new(&nine_col[..]).unwrap();
    assert_eq!(r9.header().column_count, 9);
    assert_eq!(r9.header().sample_count, 0);
    assert!(r9.read_record(&mut rec1).unwrap());
    assert!(!r9.read_record(&mut rec1).unwrap());
}

#[test]
fn header_only_vcf_yields_zero_records_and_preserves_sample_count() {
    let input = b"##fileformat=VCFv4.2\n\
                  ##contig=<ID=chr1,length=248956422>\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n";
    let mut reader = VcfReader::new(&input[..]).unwrap();
    assert_eq!(reader.header().sample_count, 2);
    assert!(!reader.read_record(&mut VcfRecord::default()).unwrap());
    assert_eq!(reader.records_read(), 0);
}

#[test]
fn rejects_compressed_magic_and_empty_input() {
    let err = VcfReader::new(&b""[..]).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::EmptyInput);
    assert!(!err.is_limit());

    let payloads: [&[u8]; 4] = [
        b"\x1f\x8b\x08\x00not_plain_text",
        b"BZh91AY&SY",
        b"\x28\xb5\x2f\xfd\x00\x58",
        b"\xfd\x37\x7a\x58\x5a\x00rest",
    ];
    for payload in payloads {
        let limits = Limits::new(4, 10);
        let err = VcfReader::with_limits(BufReader::with_capacity(1, payload), limits)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::CompressedInput);
        assert_eq!(err.line(), Some(1));
        assert!(!err.is_limit());
    }
}

#[test]
fn rejects_missing_or_malformed_headers() {
    // Only blank lines -> MissingFileFormat
    let err = VcfReader::new(&b"\n\r\n"[..]).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::MissingFileFormat);

    // Missing ##fileformat=
    let err = VcfReader::new(
        &b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t1\t.\tA\tG\t.\tPASS\t.\n"[..],
    )
    .err()
    .unwrap();
    assert_eq!(err.kind(), ErrorKind::MissingFileFormat);
    assert_eq!(err.line(), Some(1));

    // Malformed ##fileformat value
    let err = VcfReader::new(&b"##fileformat=VCFv\n"[..]).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::MissingFileFormat);

    // Missing #CHROM header (EOF after meta lines)
    let err = VcfReader::new(&b"##fileformat=VCFv4.2\n##INFO=<ID=DP>\n"[..])
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::MissingHeader);

    // Missing #CHROM header (data line immediately after meta line)
    let err = VcfReader::new(&b"##fileformat=VCFv4.2\nchr1\t10\t.\tA\tG\t.\tPASS\t.\n"[..])
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::MissingHeader);
    assert_eq!(err.line(), Some(2));

    // Wrong fixed header columns
    let err = VcfReader::new(&b"##fileformat=VCFv4.2\n#CHROM\tPOS\tREF\tALT\n"[..])
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::InvalidHeader);
    assert_eq!(err.line(), Some(2));

    // 9th column != FORMAT
    let err = VcfReader::new(
        &b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tBAD\tS1\n"[..],
    )
    .err()
    .unwrap();
    assert_eq!(err.kind(), ErrorKind::InvalidHeader);

    // Empty sample name in header
    let err = VcfReader::new(
        &b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t\n"[..],
    )
    .err()
    .unwrap();
    assert_eq!(err.kind(), ErrorKind::InvalidHeader);

    // Blank line inside header
    let err = VcfReader::new(
        &b"##fileformat=VCFv4.2\n\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"[..],
    )
    .err()
    .unwrap();
    assert_eq!(err.kind(), ErrorKind::EmptyLine);
    assert_eq!(err.line(), Some(2));
}

#[test]
fn rejects_malformed_data_records_and_enforces_sticky_error() {
    let hdr = "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";

    // Blank line inside data body
    let payload = format!("{hdr}chr1\t10\t.\tA\tG\t.\tPASS\t.\n\nchr1\t20\t.\tC\tT\t.\tPASS\t.\n");
    let mut r = VcfReader::new(payload.as_bytes()).unwrap();
    let mut rec = VcfRecord::default();
    assert!(r.read_record(&mut rec).unwrap());
    let err = r.read_record(&mut rec).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::EmptyLine);
    assert_eq!(err.line(), Some(4));
    assert_eq!(err.record_index(), Some(1));
    assert_eq!(
        r.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::AfterError
    );

    // Unexpected header line in data body
    let payload = format!("{hdr}#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n");
    let err = VcfReader::new(payload.as_bytes())
        .unwrap()
        .read_record(&mut rec)
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidHeader);

    // Fewer than 8 columns
    let payload = format!("{hdr}chr1\t10\t.\tA\tG\n");
    let err = VcfReader::new(payload.as_bytes())
        .unwrap()
        .read_record(&mut rec)
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TooFewFields { found: 5 });

    // Column count mismatch against multi-sample header
    let multi_bad = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n\
                      chr1\t10\t.\tA\tG\t.\tPASS\t.\tGT\t0/1\n";
    let err = VcfReader::new(&multi_bad[..])
        .unwrap()
        .read_record(&mut rec)
        .unwrap_err();
    assert_eq!(
        err.kind(),
        ErrorKind::ColumnCountMismatch {
            expected: 11,
            found: 10
        }
    );

    // Invalid POS (0, negative, alpha, overflow)
    for bad_pos in ["0", "-1", "+1", "abc", "", "999999999999999999999999"] {
        let payload = format!("{hdr}chr1\t{bad_pos}\t.\tA\tG\t.\tPASS\t.\n");
        let err = VcfReader::new(payload.as_bytes())
            .unwrap()
            .read_record(&mut rec)
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidPos, "for pos={bad_pos:?}");
    }

    // Invalid CHROM / REF / ALT / QUAL / FILTER
    for (line, expected) in [
        ("chr 1\t10\t.\tA\tG\t.\tPASS\t.\n", ErrorKind::InvalidChrom),
        ("\t10\t.\tA\tG\t.\tPASS\t.\n", ErrorKind::InvalidChrom),
        ("chr1\t10\t.\t\tG\t.\tPASS\t.\n", ErrorKind::InvalidRef),
        ("chr1\t10\t.\tA B\tG\t.\tPASS\t.\n", ErrorKind::InvalidRef),
        ("chr1\t10\t.\tA\t\t.\tPASS\t.\n", ErrorKind::InvalidAlt),
        ("chr1\t10\t.\tA\tG,\t.\tPASS\t.\n", ErrorKind::InvalidAlt),
        ("chr1\t10\t.\tA\t,G\t.\tPASS\t.\n", ErrorKind::InvalidAlt),
        ("chr1\t10\t.\tA\tG,,T\t.\tPASS\t.\n", ErrorKind::InvalidAlt),
        ("chr1\t10\t.\tA\tG\t\tPASS\t.\n", ErrorKind::InvalidQual),
        ("chr1\t10\t.\tA\tG\t30 0\tPASS\t.\n", ErrorKind::InvalidQual),
        ("chr1\t10\t.\tA\tG\t.\t\t.\n", ErrorKind::InvalidFilter),
        ("chr1\t10\t.\tA\tG\t.\tP S\t.\n", ErrorKind::InvalidFilter),
    ] {
        let payload = format!("{hdr}{line}");
        let err = VcfReader::new(payload.as_bytes())
            .unwrap()
            .read_record(&mut rec)
            .unwrap_err();
        assert_eq!(err.kind(), expected, "for line={line:?}");
    }
}

#[test]
fn preserves_header_lines_qual_and_last_line_without_crlf() {
    let input = b"\r\n##fileformat=VCFv4.2\r\n\
                  ##INFO=<ID=DP,Number=1,Type=Integer>\r\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n\
                  chr1\t10\trs1\tA\tG\t99.5\tPASS\tDP=42\r\n\
                  chr2\t20\t.\tC\tT\t.\tLowQual\t.\n";
    let mut reader = VcfReader::new(BufReader::with_capacity(1, &input[..])).unwrap();
    assert_eq!(
        reader.header().header_lines,
        vec![
            b"##fileformat=VCFv4.2".to_vec(),
            b"##INFO=<ID=DP,Number=1,Type=Integer>".to_vec(),
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO".to_vec(),
        ]
    );
    let mut rec = VcfRecord::default();
    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.qual, "99.5");
    assert_eq!(
        reader.last_line(),
        b"chr1\t10\trs1\tA\tG\t99.5\tPASS\tDP=42"
    );
    assert!(reader.read_record(&mut rec).unwrap());
    assert_eq!(rec.qual, ".");
    assert_eq!(reader.last_line(), b"chr2\t20\t.\tC\tT\t.\tLowQual\t.");
    assert!(!reader.read_record(&mut rec).unwrap());
}

#[test]
fn enforces_max_line_bytes_and_max_records_limits() {
    let input = b"##fileformat=VCFv4.2\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                  chr1\t10\t.\tA\tG\t.\tPASS\t.\n\
                  chr1\t20\t.\tC\tT\t.\tPASS\tVERY_LONG_INFO_FIELD_EXCEEDING_LIMIT\n";
    let mut r = VcfReader::with_limits(&input[..], Limits::new(50, 10)).unwrap();
    let mut rec = VcfRecord::default();
    assert!(r.read_record(&mut rec).unwrap());
    let err = r.read_record(&mut rec).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::LineTooLong { limit: 50 });
    assert_eq!(err.line(), Some(4));
    assert!(err.is_limit());

    let input2 = b"##fileformat=VCFv4.2\n\
                   #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                   chr1\t10\t.\tA\tG\t.\tPASS\t.\n\
                   chr1\t20\t.\tC\tT\t.\tPASS\t.\n\
                   chr1\t30\t.\tG\tA\t.\tPASS\t.\n";
    let mut r2 = VcfReader::with_limits(&input2[..], Limits::new(1024, 2)).unwrap();
    assert!(r2.read_record(&mut rec).unwrap());
    assert!(r2.read_record(&mut rec).unwrap());
    let err2 = r2.read_record(&mut rec).unwrap_err();
    assert_eq!(err2.kind(), ErrorKind::TooManyRecords { limit: 2 });
    assert_eq!(err2.line(), Some(5));
    assert_eq!(err2.record_index(), Some(2));
    assert!(err2.is_limit());
}
