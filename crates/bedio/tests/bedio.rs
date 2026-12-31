use std::io::BufReader;

use moonwater_bedio::{write_bed3, write_record, BedReader, BedRecord, ErrorKind, Limits};

#[test]
fn parses_bed3_and_bed6_with_comments_ucsc_headers_blank_lines_and_crlf() {
    let input = b"\r\n# header comment\r\ntrack name=\"demo\" description=\"test\"\n\
                  track\tname=tab_track\r\n\
                  track\n\
                  browser position chr1:1-1000\n\
                  browser\thide all\n\
                  browser\r\n\
                  \n\
                  chr1\t10\t20\r\n\
                  chr1\t30\t45\tpeak1\t100\t+\n\
                  track1\t0\t5\n\
                  browser2\t100\t200\textra";

    let mut reader = BedReader::new(&input[..]);
    let mut rec = BedRecord::default();
    let mut got = Vec::new();
    while reader.read_record(&mut rec).unwrap() {
        got.push((rec.chrom.clone(), rec.start, rec.end, rec.len()));
    }

    assert_eq!(
        got,
        vec![
            ("chr1".to_string(), 10, 20, 10),
            ("chr1".to_string(), 30, 45, 15),
            ("track1".to_string(), 0, 5, 5),
            ("browser2".to_string(), 100, 200, 100),
        ]
    );
    assert_eq!(reader.records_read(), 4);
    assert_eq!(reader.blank_lines_skipped(), 2);
    assert_eq!(reader.header_or_comment_lines_skipped(), 7);
    assert_eq!(reader.lines_read(), 13);
}

#[test]
fn one_byte_bufreader_invariance() {
    let input = b"# comment\ntrack name=x\r\nchr1\t0\t10\r\nchr2\t50\t75\tname\n";
    let mut r_full = BedReader::new(&input[..]);
    let mut r_tiny = BedReader::new(BufReader::with_capacity(1, &input[..]));

    let mut rec1 = BedRecord::default();
    let mut rec2 = BedRecord::default();
    loop {
        let a = r_full.read_record(&mut rec1).unwrap();
        let b = r_tiny.read_record(&mut rec2).unwrap();
        assert_eq!(a, b);
        if !a {
            break;
        }
        assert_eq!(rec1, rec2);
    }
}

#[test]
fn empty_and_header_only_inputs_yield_zero_records() {
    for payload in [
        &b""[..],
        &b"\n\r\n\n"[..],
        &b"# only comments\ntrack name=empty\nbrowser full\n"[..],
    ] {
        let mut reader = BedReader::new(payload);
        let mut rec = BedRecord::default();
        assert!(!reader.read_record(&mut rec).unwrap());
        assert_eq!(reader.records_read(), 0);
    }
}

#[test]
fn rejects_compressed_magic_even_with_one_byte_bufreader_and_tiny_line_limit() {
    let payloads: [&[u8]; 4] = [
        b"\x1f\x8b\x08\x00not_a_bed_line_at_all_no_newline",
        b"BZh91AY&SY",
        b"\x28\xb5\x2f\xfd\x00\x58",
        b"\xfd\x37\x7a\x58\x5a\x00rest",
    ];
    for payload in payloads {
        let limits = Limits::new(4, 10);
        let mut reader = BedReader::with_limits(BufReader::with_capacity(1, payload), limits);
        let mut rec = BedRecord::default();
        let err = reader.read_record(&mut rec).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::CompressedInput);
        assert_eq!(err.line(), Some(1));
        assert_eq!(err.record_index(), None);
        assert!(!err.is_limit());

        // Sticky error state.
        let after = reader.read_record(&mut rec).unwrap_err();
        assert_eq!(after.kind(), ErrorKind::AfterError);
    }
}

#[test]
fn rejects_malformed_fields_coords_and_empty_or_inverted_intervals() {
    // Space-separated instead of tab-separated.
    let err = BedReader::new(&b"chr1 10 20\n"[..])
        .read_record(&mut BedRecord::default())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TooFewFields { found: 1 });
    assert_eq!(err.line(), Some(1));
    assert_eq!(err.record_index(), Some(0));

    // Only 2 tab-separated fields.
    let err = BedReader::new(&b"chr1\t10\n"[..])
        .read_record(&mut BedRecord::default())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TooFewFields { found: 2 });

    // Empty chrom or whitespace/non-ASCII in chrom.
    for bad in [
        &b"\t10\t20\n"[..],
        &b"chr 1\t10\t20\n"[..],
        &b"chr\x80\t10\t20\n"[..],
        &b"   \n"[..],
    ] {
        let err = BedReader::new(bad)
            .read_record(&mut BedRecord::default())
            .unwrap_err();
        assert!(matches!(
            err.kind(),
            ErrorKind::InvalidChrom | ErrorKind::TooFewFields { .. }
        ));
    }

    // Malformed start/end coordinates (negative, plus sign, alpha, spaces, overflow).
    for bad in [
        &b"chr1\t-1\t10\n"[..],
        &b"chr1\t+1\t10\n"[..],
        &b"chr1\tabc\t10\n"[..],
        &b"chr1\t 1\t10\n"[..],
        &b"chr1\t999999999999999999999999\t10\n"[..],
    ] {
        let err = BedReader::new(bad)
            .read_record(&mut BedRecord::default())
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidStart);
    }
    for bad in [
        &b"chr1\t0\t-5\n"[..],
        &b"chr1\t0\t10.5\n"[..],
        &b"chr1\t0\t\n"[..],
        &b"chr1\t0\t999999999999999999999999\n"[..],
    ] {
        let err = BedReader::new(bad)
            .read_record(&mut BedRecord::default())
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidEnd);
    }

    // Empty [10, 10) and inverted [20, 10) intervals.
    let mut r = BedReader::new(&b"chr1\t0\t5\nchr1\t10\t10\n"[..]);
    let mut rec = BedRecord::default();
    assert!(r.read_record(&mut rec).unwrap());
    let err = r.read_record(&mut rec).unwrap_err();
    assert_eq!(
        err.kind(),
        ErrorKind::EmptyOrInvertedInterval { start: 10, end: 10 }
    );
    assert_eq!(err.line(), Some(2));
    assert_eq!(err.record_index(), Some(1));

    let err = BedReader::new(&b"chr1\t20\t10\n"[..])
        .read_record(&mut BedRecord::default())
        .unwrap_err();
    assert_eq!(
        err.kind(),
        ErrorKind::EmptyOrInvertedInterval { start: 20, end: 10 }
    );
}

#[test]
fn enforces_max_line_bytes_and_max_records_limits() {
    let input = b"chr1\t0\t10\nchr1\t10\t2000000000000\n";
    let mut r = BedReader::with_limits(&input[..], Limits::new(12, 10));
    let mut rec = BedRecord::default();
    assert!(r.read_record(&mut rec).unwrap());
    let err = r.read_record(&mut rec).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::LineTooLong { limit: 12 });
    assert_eq!(err.line(), Some(2));
    assert!(err.is_limit());

    let input2 = b"chr1\t0\t10\nchr1\t20\t30\nchr1\t40\t50\n";
    let mut r2 = BedReader::with_limits(&input2[..], Limits::new(1024, 2));
    assert!(r2.read_record(&mut rec).unwrap());
    assert!(r2.read_record(&mut rec).unwrap());
    let err2 = r2.read_record(&mut rec).unwrap_err();
    assert_eq!(err2.kind(), ErrorKind::TooManyRecords { limit: 2 });
    assert_eq!(err2.line(), Some(3));
    assert_eq!(err2.record_index(), Some(2));
    assert!(err2.is_limit());
}

#[test]
fn writer_emits_canonical_bed3_and_rejects_invalid_records() {
    let mut out = Vec::new();
    write_bed3(&mut out, "chr1", 0, 100).unwrap();
    write_record(&mut out, &BedRecord::new("chrX", 5, 10)).unwrap();
    assert_eq!(out, b"chr1\t0\t100\nchrX\t5\t10\n");

    let mut bad = Vec::new();
    assert_eq!(
        write_bed3(&mut bad, "", 0, 10).unwrap_err().kind(),
        ErrorKind::InvalidWrite
    );
    assert_eq!(
        write_bed3(&mut bad, "chr 1", 0, 10).unwrap_err().kind(),
        ErrorKind::InvalidWrite
    );
    assert_eq!(
        write_bed3(&mut bad, "chr1", 10, 10).unwrap_err().kind(),
        ErrorKind::InvalidWrite
    );
    assert_eq!(
        write_bed3(&mut bad, "chr1", 20, 10).unwrap_err().kind(),
        ErrorKind::InvalidWrite
    );
    assert!(bad.is_empty());
}
