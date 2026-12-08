use std::io::BufReader;

use moonwater_seqio::{ErrorKind, FastaReader, FastaRecord, ReaderLimits};

fn read_all(input: &[u8]) -> Result<Vec<FastaRecord>, moonwater_seqio::Error> {
    // Exercise both a whole-slice reader and a 1-byte buffer that splits every line.
    let whole: Result<Vec<_>, _> = FastaReader::new(input).collect();
    let tiny: Result<Vec<_>, _> = FastaReader::new(BufReader::with_capacity(1, input)).collect();
    match (&whole, &tiny) {
        (Ok(a), Ok(b)) => assert_eq!(a, b),
        (Err(a), Err(b)) => {
            assert_eq!(a.kind(), b.kind());
            assert_eq!(a.line(), b.line());
        }
        _ => panic!("buffer size changed the outcome: {whole:?} vs {tiny:?}"),
    }
    whole
}

fn rec(h: &str, s: &str) -> FastaRecord {
    FastaRecord::new(h.as_bytes(), s.as_bytes())
}

fn kind(input: &[u8]) -> (ErrorKind, Option<u64>, Option<u64>) {
    let e = read_all(input).unwrap_err();
    (e.kind(), e.line(), e.record_index())
}

#[test]
fn multi_line_records() {
    let got = read_all(b">a desc here\nACGT\nAC\n>b\nGG\n").unwrap();
    assert_eq!(got, vec![rec("a desc here", "ACGTAC"), rec("b", "GG")]);
    assert_eq!(got[0].id(), b"a");
    assert_eq!(got[0].description(), Some(&b"desc here"[..]));
    assert_eq!(got[1].description(), None);
}

#[test]
fn crlf_and_missing_final_newline() {
    let got = read_all(b">a\r\nAC\r\nGT\r\n>b\r\nTT").unwrap();
    assert_eq!(got, vec![rec("a", "ACGT"), rec("b", "TT")]);
}

#[test]
fn empty_input_and_blank_lines() {
    assert_eq!(read_all(b"").unwrap(), vec![]);
    assert_eq!(read_all(b"\n\r\n").unwrap(), vec![]);
    let got = read_all(b"\n\n>a\nAC\n\nGT\n\n>b\n\n").unwrap();
    assert_eq!(got, vec![rec("a", "ACGT"), rec("b", "")]);
}

#[test]
fn empty_sequences_and_headers() {
    let got = read_all(b">\n>x\n>y\nA\n").unwrap();
    assert_eq!(got, vec![rec("", ""), rec("x", ""), rec("y", "A")]);
}

#[test]
fn case_and_alphabet_are_preserved() {
    let got = read_all(b">p\nacgtNNRYKM-*.\n").unwrap();
    assert_eq!(got[0].seq, b"acgtNNRYKM-*.");
}

#[test]
fn header_bytes_kept_verbatim() {
    let got = read_all(b">id\twith tab \xff\xfe\n").unwrap();
    assert_eq!(got[0].header, b"id\twith tab \xff\xfe");
    assert_eq!(got[0].id(), b"id");
}

#[test]
fn rejects_text_before_first_header() {
    assert_eq!(
        kind(b"ACGT\n>a\nAC\n"),
        (ErrorKind::MissingHeader, Some(1), None)
    );
    assert_eq!(
        kind(b"\n\nnope\n"),
        (ErrorKind::MissingHeader, Some(3), None)
    );
    assert_eq!(
        kind(b"@fastq\nACGT\n+\nIIII\n"),
        (ErrorKind::MissingHeader, Some(1), None)
    );
}

#[test]
fn rejects_comment_lines() {
    assert_eq!(
        kind(b">a\nAC\n;old comment\n"),
        (ErrorKind::CommentLine, Some(3), Some(0))
    );
}

#[test]
fn rejects_non_printable_sequence_bytes() {
    assert_eq!(
        kind(b">a\nAC\n>b\nAC GT\n"),
        (
            ErrorKind::InvalidSequenceByte {
                byte: b' ',
                column: 3
            },
            Some(4),
            Some(1)
        )
    );
    assert_eq!(
        kind(b">a\nAC\tGT\n").0,
        ErrorKind::InvalidSequenceByte {
            byte: b'\t',
            column: 3
        }
    );
    // A lone carriage return mid-line is not a line break.
    assert_eq!(
        kind(b">a\nAC\rGT\n").0,
        ErrorKind::InvalidSequenceByte {
            byte: b'\r',
            column: 3
        }
    );
    assert_eq!(
        kind(b">a\nAC\xc3\xa9\n").0,
        ErrorKind::InvalidSequenceByte {
            byte: 0xc3,
            column: 3
        }
    );
}

#[test]
fn rejects_compressed_input() {
    let gzip = [0x1f, 0x8b, 0x08, 0x00, 0x00];
    let zstd = [0x28, 0xb5, 0x2f, 0xfd, 0x00];
    let xz = [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00];
    for input in [&gzip[..], &zstd[..], &xz[..], b"BZh91AY&SY"] {
        let e = FastaReader::new(input).next().unwrap().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::CompressedInput, "{input:?}");
        let e1 = FastaReader::new(std::io::BufReader::with_capacity(1, input))
            .next()
            .unwrap()
            .unwrap_err();
        assert_eq!(e1.kind(), ErrorKind::CompressedInput, "1-byte {input:?}");
    }
}

#[test]
fn enforces_record_limit_without_truncating() {
    let limits = ReaderLimits::new(8);
    let ok: Vec<_> = FastaReader::with_limits(&b">a\nACG\nTA\n"[..], limits)
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ok, vec![rec("a", "ACGTA")]);

    let mut r = FastaReader::with_limits(&b">a\nACG\nTA\n>b\nACGTACGTAC\n"[..], limits);
    assert!(r.next().unwrap().is_ok());
    let e = r.next().unwrap().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::RecordTooLarge { limit: 8 });
    assert_eq!(e.record_index(), Some(1));
    assert!(r.next().is_none());
}

#[test]
fn reader_refuses_to_continue_after_error() {
    let mut r = FastaReader::new(&b"junk\n>a\nAC\n"[..]);
    let mut record = FastaRecord::default();
    assert_eq!(
        r.read_record(&mut record).unwrap_err().kind(),
        ErrorKind::MissingHeader
    );
    assert_eq!(
        r.read_record(&mut record).unwrap_err().kind(),
        ErrorKind::AfterError
    );
}

#[test]
fn read_record_reuses_buffer() {
    let mut r = FastaReader::new(&b">a\nACGTACGT\n>b\nA\n"[..]);
    let mut record = FastaRecord::default();
    assert!(r.read_record(&mut record).unwrap());
    let cap = record.seq.capacity();
    assert!(r.read_record(&mut record).unwrap());
    assert_eq!(record, rec("b", "A"));
    assert_eq!(record.seq.capacity(), cap);
    assert!(!r.read_record(&mut record).unwrap());
    assert!(!r.read_record(&mut record).unwrap());
    assert_eq!(r.records_read(), 2);
}

#[test]
fn errors_display_position() {
    let e = read_all(b">a\nAC GT\n").unwrap_err();
    assert_eq!(
        e.to_string(),
        "sequence byte 0x20 at column 3 is not printable ASCII (line 2) (record 0)"
    );
}
