use std::io::BufReader;

use moonwater_seqio::{ErrorKind, FastqReader, FastqRecord, ReaderLimits};

fn read_all(input: &[u8]) -> Result<Vec<FastqRecord>, moonwater_seqio::Error> {
    let whole: Result<Vec<_>, _> = FastqReader::new(input).collect();
    let tiny: Result<Vec<_>, _> = FastqReader::new(BufReader::with_capacity(1, input)).collect();
    match (&whole, &tiny) {
        (Ok(a), Ok(b)) => assert_eq!(a, b),
        (Err(a), Err(b)) => {
            assert_eq!(a.kind(), b.kind());
            assert_eq!(a.line(), b.line());
        }
        _ => panic!("buffer size changed the outcome: {whole:?} vs {tiny:?}"),
    }
    for cap in [None, Some(1usize), Some(7), Some(16), Some(32)] {
        let mut borrowed = Vec::new();
        let res = match cap {
            None => FastqReader::new(input).try_for_each_record(|r| {
                borrowed.push(r.to_owned());
                Ok::<(), moonwater_seqio::Error>(())
            }),
            Some(c) => {
                FastqReader::new(BufReader::with_capacity(c, input)).try_for_each_record(|r| {
                    borrowed.push(r.to_owned());
                    Ok::<(), moonwater_seqio::Error>(())
                })
            }
        };
        match (&whole, res) {
            (Ok(exp), Ok(())) => assert_eq!(&borrowed, exp, "cap={cap:?}"),
            (Err(a), Err(b)) => {
                assert_eq!(a.kind(), b.kind(), "cap={cap:?}");
                assert_eq!(a.line(), b.line(), "cap={cap:?}");
                assert_eq!(a.record_index(), b.record_index(), "cap={cap:?}");
            }
            (exp, got) => panic!("try_for_each_record diverged cap={cap:?}: {exp:?} vs {got:?}"),
        }
    }
    whole
}

fn rec(h: &str, s: &str, q: &str) -> FastqRecord {
    FastqRecord::new(h.as_bytes(), s.as_bytes(), q.as_bytes())
}

fn kind(input: &[u8]) -> (ErrorKind, Option<u64>, Option<u64>) {
    let e = read_all(input).unwrap_err();
    (e.kind(), e.line(), e.record_index())
}

#[test]
fn basic_records() {
    let got = read_all(b"@r1 lane=1\nACGT\n+\nIIII\n@r2\nNN\n+r2\n!~\n").unwrap();
    assert_eq!(
        got,
        vec![rec("r1 lane=1", "ACGT", "IIII"), rec("r2", "NN", "!~")]
    );
    assert_eq!(got[0].id(), b"r1");
}

#[test]
fn quality_may_start_with_at_sign() {
    let got = read_all(b"@r1\nAC\n+\n@@\n@r2\nG\n+\n@\n").unwrap();
    assert_eq!(got, vec![rec("r1", "AC", "@@"), rec("r2", "G", "@")]);
}

#[test]
fn crlf_blank_lines_between_records_and_no_final_newline() {
    let got = read_all(b"\r\n@r1\r\nAC\r\n+\r\nII\r\n\n\n@r2\nG\n+\nI").unwrap();
    assert_eq!(got, vec![rec("r1", "AC", "II"), rec("r2", "G", "I")]);
}

#[test]
fn empty_sequence() {
    let got = read_all(b"@e\n\n+\n\n@f\nA\n+\nI\n").unwrap();
    assert_eq!(got, vec![rec("e", "", ""), rec("f", "A", "I")]);
}

#[test]
fn empty_input() {
    assert_eq!(read_all(b"").unwrap(), vec![]);
}

#[test]
fn rejects_missing_header() {
    assert_eq!(
        kind(b">fasta\nACGT\n"),
        (ErrorKind::MissingHeader, Some(1), None)
    );
    assert_eq!(
        kind(b"@r1\nAC\n+\nII\nAC\n"),
        (ErrorKind::MissingHeader, Some(5), None)
    );
}

#[test]
fn rejects_truncated_records() {
    for (input, line) in [
        (&b"@r1\n"[..], 2),
        (b"@r1\nACGT\n", 3),
        (b"@r1\nACGT\n+\n", 4),
        (b"@r1", 2),
    ] {
        assert_eq!(
            kind(input),
            (ErrorKind::TruncatedRecord, Some(line), Some(0)),
            "{input:?}"
        );
    }
}

#[test]
fn rejects_bad_separator() {
    assert_eq!(
        kind(b"@r1\nAC\n-\nII\n"),
        (ErrorKind::MissingSeparator, Some(3), Some(0))
    );
    assert_eq!(
        kind(b"@r1\nAC\nII\n+\n"),
        (ErrorKind::MissingSeparator, Some(3), Some(0))
    );
    assert_eq!(
        kind(b"@r1\nAC\n+r2\nII\n"),
        (ErrorKind::SeparatorMismatch, Some(3), Some(0))
    );
    assert_eq!(
        kind(b"@r1\nAC\n+r1-and-a-much-longer-name\nII\n").0,
        ErrorKind::SeparatorMismatch
    );
}

#[test]
fn rejects_length_mismatch_including_wrapped_fastq() {
    assert_eq!(
        kind(b"@r1\nACGT\n+\nIII\n"),
        (
            ErrorKind::LengthMismatch {
                sequence: 4,
                quality: 3
            },
            Some(4),
            Some(0)
        )
    );
    assert_eq!(
        kind(b"@r1\nAC\n+\nIIII\n").0,
        ErrorKind::LengthMismatch {
            sequence: 2,
            quality: 4
        }
    );
    // Wrapped FASTQ is not guessed at.
    assert_eq!(
        kind(b"@r1\nAC\nGT\n+\nIIII\n").0,
        ErrorKind::MissingSeparator
    );
}

#[test]
fn rejects_non_printable_bytes() {
    assert_eq!(
        kind(b"@r1\nA C\n+\nIII\n").0,
        ErrorKind::InvalidSequenceByte {
            byte: b' ',
            column: 2
        }
    );
    assert_eq!(
        kind(b"@r1\nACG\n+\nI I\n"),
        (
            ErrorKind::InvalidQualityByte {
                byte: b' ',
                column: 2
            },
            Some(4),
            Some(0)
        )
    );
    assert_eq!(
        kind(b"@r1\nACG\n+\nII\x7f\n").0,
        ErrorKind::InvalidQualityByte {
            byte: 0x7f,
            column: 3
        }
    );
}

#[test]
fn rejects_compressed_input() {
    let e = FastqReader::new(&[0x1f, 0x8b, 0x08][..])
        .next()
        .unwrap()
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::CompressedInput);
}

#[test]
fn enforces_record_limit() {
    let limits = ReaderLimits::new(10);
    let input = b"@r\nACGT\n+\nIIII\n@r\nACGTA\n+\nIIIII\n";
    let mut r = FastqReader::with_limits(&input[..], limits);
    assert_eq!(r.next().unwrap().unwrap(), rec("r", "ACGT", "IIII"));
    let e = r.next().unwrap().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::RecordTooLarge { limit: 10 });
    assert!(r.next().is_none());

    let mut r2 = FastqReader::with_limits(&input[..], limits);
    let mut seen = Vec::new();
    let e2 = r2
        .try_for_each_record(|rf| {
            seen.push(rf.to_owned());
            Ok::<(), moonwater_seqio::Error>(())
        })
        .unwrap_err();
    assert_eq!(seen, vec![rec("r", "ACGT", "IIII")]);
    assert_eq!(e2.kind(), ErrorKind::RecordTooLarge { limit: 10 });
    let after = r2
        .try_for_each_record(|_| Ok::<(), moonwater_seqio::Error>(()))
        .unwrap_err();
    assert_eq!(after.kind(), ErrorKind::AfterError);
}

#[test]
fn read_record_reuses_buffer() {
    let mut r = FastqReader::new(&b"@a\nACGT\n+\nIIII\n@b\nA\n+\nI\n"[..]);
    let mut record = FastqRecord::default();
    assert!(r.read_record(&mut record).unwrap());
    assert!(r.read_record(&mut record).unwrap());
    assert_eq!(record, rec("b", "A", "I"));
    assert!(!r.read_record(&mut record).unwrap());
    assert_eq!(r.records_read(), 2);
}

#[test]
fn try_for_each_record_callback_abort_preserves_stream_position() {
    #[derive(Debug)]
    enum CbErr {
        Seq,
        Stop(Vec<u8>),
    }
    impl From<moonwater_seqio::Error> for CbErr {
        fn from(_: moonwater_seqio::Error) -> Self {
            CbErr::Seq
        }
    }

    let input = b"@r1 d1\nACGT\n+\nIIII\n@r2 d2\nGGCC\n+r2 d2\nHHHH\n@r3\nTT\n+\n!!\n";
    let mut r = FastqReader::new(&input[..]);
    let err = r
        .try_for_each_record(|rf| {
            if rf.id() == b"r2" {
                assert_eq!(rf.description(), Some(&b"d2"[..]));
                return Err(CbErr::Stop(rf.seq.to_vec()));
            }
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(err, CbErr::Stop(s) if s == b"GGCC"));
    assert_eq!(r.records_read(), 2);

    // The next record (`r3`) must still be readable cleanly without losing stream alignment.
    let mut next = FastqRecord::default();
    assert!(r.read_record(&mut next).unwrap());
    assert_eq!(next, rec("r3", "TT", "!!"));
    assert!(!r.read_record(&mut next).unwrap());
    assert_eq!(r.records_read(), 3);
}
