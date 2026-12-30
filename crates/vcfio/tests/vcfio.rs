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

#[test]
fn push_vcf_decoder_matches_vcf_reader_across_arbitrary_chunk_sizes() {
    use moonwater_vcfio::{PushVcfDecoder, PushVcfError};

    let sample_vcfs: &[&[u8]] = &[
        // Multi-sample with CRLF + unterminated final record
        b"\r\n##fileformat=VCFv4.2\r\n\
          ##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\r\n\
          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\r\n\
          chr1\t100\t.\tA\tG\t50.5\tPASS\tDP=20\tGT\t0/1\t1/1\r\n\
          chr2\t200\trs1\tAT\tA,ATT\t.\tLowQual\tDP=5\tGT\t0/0\t0/1",
        // Header-only (0 records)
        b"##fileformat=VCFv4.3\n\
          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        // Wide >64-byte lines crossing SWAR/64-byte boundaries
        b"##fileformat=VCFv4.2\n\
          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\tS3\tS4\tS5\tS6\tS7\tS8\n\
          chr10\t1234567\t.\tACGTACGT\tA\t99\tPASS\tDP=999;MQ=60\tGT:DP\t0/1:30\t0/0:25\t1/1:40\t0/1:35\t0/0:20\t0/1:18\t1/1:50\t0/0:12\n\
          chrX\t999\t.\tC\tT\t42\tPASS\t.\tGT:DP\t0/1:10\t0/0:10\t0/0:10\t0/0:10\t0/0:10\t0/0:10\t0/0:10\t0/0:10\n",
    ];

    for &input in sample_vcfs {
        let mut reader = VcfReader::new(input).unwrap();
        let ref_header = reader.header().clone();
        let mut ref_records = Vec::new();
        let mut rec = VcfRecord::default();
        while reader.read_record(&mut rec).unwrap() {
            ref_records.push((
                rec.clone(),
                reader.last_line().to_vec(),
                reader.lines_read(),
                reader.records_read() - 1,
            ));
        }

        for chunk_size in [1usize, 2, 3, 5, 6, 7, 13, 63, 64, 65, 4096] {
            let mut dec = PushVcfDecoder::new();
            let mut got = Vec::new();
            let got_hdr = {
                let mut cb = |_hdr: &moonwater_vcfio::VcfHeader,
                              r: &mut VcfRecord,
                              raw: &[u8],
                              line_no: u64,
                              rec_idx: u64|
                 -> Result<(), &'static str> {
                    got.push((r.clone(), raw.to_vec(), line_no, rec_idx));
                    Ok(())
                };
                for chunk in input.chunks(chunk_size) {
                    dec.push(chunk, &mut cb).unwrap();
                }
                dec.finish(&mut cb).unwrap()
            };
            assert_eq!(
                got_hdr, ref_header,
                "header mismatch chunk_size={chunk_size}"
            );
            assert_eq!(got, ref_records, "record mismatch chunk_size={chunk_size}");
            assert_eq!(dec.records_read(), ref_records.len() as u64);

            // Sticky AfterError after finish.
            let mut noop = |_: &moonwater_vcfio::VcfHeader,
                            _: &mut VcfRecord,
                            _: &[u8],
                            _: u64,
                            _: u64|
             -> Result<(), &'static str> { Ok(()) };
            let after = dec.push(b"x", &mut noop).unwrap_err();
            assert!(matches!(after, PushVcfError::Decode(e) if e.kind() == ErrorKind::AfterError));
        }
    }
}

#[test]
fn push_vcf_decoder_matches_errors_limits_and_callback_propagation() {
    use moonwater_vcfio::{PushVcfDecoder, PushVcfError};

    type ErrCase<'a> = (&'a [u8], Limits, ErrorKind, Option<u64>, Option<u64>);
    let err_cases: &[ErrCase<'_>] = &[
        (b"", Limits::default(), ErrorKind::EmptyInput, None, None),
        (
            b"\x1f\x8b\x08\x00\x00\x00\x00",
            Limits::default(),
            ErrorKind::CompressedInput,
            Some(1),
            None,
        ),
        (
            b"\x1f\x8b",
            Limits::default(),
            ErrorKind::CompressedInput,
            Some(1),
            None,
        ),
        (
            b"##fileformat=VCFv4.2\n",
            Limits::default(),
            ErrorKind::MissingHeader,
            None,
            None,
        ),
        (
            b"not_a_header\n",
            Limits::default(),
            ErrorKind::MissingFileFormat,
            Some(1),
            None,
        ),
        (
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t.\tPASS\t.\nchr1\t20\t.\tC\tT\t.\tPASS\tVERY_LONG_INFO_FIELD_EXCEEDING_LIMIT\n",
            Limits::new(50, 10),
            ErrorKind::LineTooLong { limit: 50 },
            Some(4),
            Some(1),
        ),
        (
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t.\tPASS\t.\nchr1\t20\t.\tC\tT\t.\tPASS\t.\nchr1\t30\t.\tG\tA\t.\tPASS\t.\n",
            Limits::new(1024, 2),
            ErrorKind::TooManyRecords { limit: 2 },
            Some(5),
            Some(2),
        ),
    ];

    for &(input, limits, ref expected_kind, exp_line, exp_rec) in err_cases {
        for chunk_size in [1usize, 3, 64] {
            let mut dec = PushVcfDecoder::with_limits(limits);
            let mut cb = |_h: &moonwater_vcfio::VcfHeader,
                          _r: &mut VcfRecord,
                          _raw: &[u8],
                          _l: u64,
                          _i: u64|
             -> Result<(), ()> { Ok(()) };
            let mut err = None;
            for chunk in input.chunks(chunk_size) {
                if let Err(e) = dec.push(chunk, &mut cb) {
                    err = Some(e);
                    break;
                }
            }
            if err.is_none() {
                err = dec.finish(&mut cb).err();
            }
            match err.expect("expected decode error") {
                PushVcfError::Decode(e) => {
                    assert_eq!(e.kind(), *expected_kind, "chunk_size={chunk_size}");
                    assert_eq!(e.line(), exp_line, "chunk_size={chunk_size}");
                    assert_eq!(e.record_index(), exp_rec, "chunk_size={chunk_size}");
                }
                PushVcfError::Callback(()) => panic!("unexpected callback error"),
            }
            // Sticky AfterError on subsequent push/finish.
            assert!(matches!(
                dec.finish(&mut cb),
                Err(PushVcfError::Decode(e)) if e.kind() == ErrorKind::AfterError
            ));
        }
    }

    // Callback error propagation and sticky failure.
    let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t.\tPASS\t.\n";
    let mut dec = PushVcfDecoder::new();
    let mut cb = |_h: &moonwater_vcfio::VcfHeader,
                  _r: &mut VcfRecord,
                  _raw: &[u8],
                  _l: u64,
                  _i: u64|
     -> Result<(), &'static str> { Err("stop_now") };
    let res = dec.push(vcf, &mut cb);
    assert!(matches!(res, Err(PushVcfError::Callback("stop_now"))));
    assert!(matches!(
        dec.push(b"more", &mut cb),
        Err(PushVcfError::Decode(e)) if e.kind() == ErrorKind::AfterError
    ));
}

#[test]
fn crlf_max_line_bytes_and_header_id_field_duplicate_sample_checks() {
    use moonwater_vcfio::{PushVcfDecoder, PushVcfError};

    // Content length of the data line is 22 bytes: "chr1\t10\t.\tA\tG\t.\tPASS\t."
    let data_line = b"chr1\t10\t.\tA\tG\t.\tPASS\t.";
    assert_eq!(data_line.len(), 22);
    let hdr = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
    let mut lf = hdr.to_vec();
    lf.extend_from_slice(data_line);
    lf.push(b'\n');
    let mut crlf =
        b"##fileformat=VCFv4.2\r\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n".to_vec();
    crlf.extend_from_slice(data_line);
    crlf.extend_from_slice(b"\r\n");

    let exact_hdr_len = b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO".len(); // 38
    let exact = Limits::new(exact_hdr_len, 100);
    let mut rec = VcfRecord::default();
    assert!(VcfReader::with_limits(lf.as_slice(), exact)
        .unwrap()
        .read_record(&mut rec)
        .unwrap());
    assert!(VcfReader::with_limits(crlf.as_slice(), exact)
        .unwrap()
        .read_record(&mut rec)
        .unwrap());

    // Push parity at 1-byte and full-slice boundaries for CRLF at exact max_line_bytes.
    for chunk_sz in [1usize, 7, crlf.len()] {
        let mut dec = PushVcfDecoder::with_limits(exact);
        let mut count = 0usize;
        let mut cb = |_: &moonwater_vcfio::VcfHeader,
                      _: &mut VcfRecord,
                      _: &[u8],
                      _: u64,
                      _: u64|
         -> Result<(), ()> {
            count += 1;
            Ok(())
        };
        for c in crlf.chunks(chunk_sz) {
            dec.push(c, &mut cb).unwrap();
        }
        dec.finish(&mut cb).unwrap();
        assert_eq!(count, 1, "chunk_sz={chunk_sz}");
    }

    // One byte tighter than header content rejects both LF and CRLF.
    let too_small = Limits::new(exact_hdr_len - 1, 100);
    assert!(matches!(
        VcfReader::with_limits(lf.as_slice(), too_small)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::LineTooLong { .. }
    ));
    assert!(matches!(
        VcfReader::with_limits(crlf.as_slice(), too_small)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::LineTooLong { .. }
    ));

    // Exact cap on data line with trailing `\rX\n` must fail closed.
    let hdr_short = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
    let mut cr_x = hdr_short.to_vec();
    cr_x.extend_from_slice(b"chr1\t10\t.\tA\tG\t.\tPASS\t.");
    cr_x.extend_from_slice(&vec![b'x'; exact_hdr_len - 22]);
    cr_x.extend_from_slice(b"\rX\n");
    let mut r_crx = VcfReader::with_limits(cr_x.as_slice(), exact).unwrap();
    assert!(matches!(
        r_crx.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::LineTooLong { .. }
    ));

    // Duplicate #CHROM sample IDs rejected globally (A2).
    let dup_sample =
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS1\n";
    assert_eq!(
        VcfReader::new(dup_sample.as_slice()).err().unwrap().kind(),
        ErrorKind::InvalidHeader
    );

    // Invalid ID token (space) rejected.
    let bad_id = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\trs 1\tA\tG\t.\tPASS\t.\n";
    let mut r_id = VcfReader::new(bad_id.as_slice()).unwrap();
    assert_eq!(
        r_id.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::InvalidId
    );

    // Empty INFO field and control byte in sample rejected with InvalidField.
    let empty_info = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t.\tPASS\t\n";
    let mut r_info = VcfReader::new(empty_info.as_slice()).unwrap();
    assert_eq!(
        r_info.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::InvalidField
    );

    let ctrl_sample = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\nchr1\t10\t.\tA\tG\t.\tPASS\t.\tGT\t0/\x01\n";
    let mut r_ctrl = VcfReader::new(ctrl_sample.as_slice()).unwrap();
    assert_eq!(
        r_ctrl.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::InvalidField
    );

    // HeaderTooLarge (bytes and lines) enforced in both pull and push.
    let lim_bytes = Limits::default().with_max_header_bytes(25);
    assert!(matches!(
        VcfReader::with_limits(hdr.as_slice(), lim_bytes)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::HeaderTooLarge { limit: 25 }
    ));
    let lim_lines = Limits::default().with_max_header_lines(1);
    assert!(matches!(
        VcfReader::with_limits(hdr.as_slice(), lim_lines)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::HeaderTooLarge { limit: 1 }
    ));
    let mut dec = PushVcfDecoder::with_limits(lim_lines);
    let mut noop = |_: &moonwater_vcfio::VcfHeader,
                    _: &mut VcfRecord,
                    _: &[u8],
                    _: u64,
                    _: u64|
     -> Result<(), ()> { Ok(()) };
    assert!(matches!(
        dec.push(hdr, &mut noop),
        Err(PushVcfError::Decode(e)) if e.kind() == ErrorKind::HeaderTooLarge { limit: 1 }
    ));
}
