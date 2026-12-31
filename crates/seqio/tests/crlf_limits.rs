//! LF/CRLF `max_record_bytes` parity tests for `moonwater-seqio` (pull & push).

#![forbid(unsafe_code)]

use moonwater_seqio::{
    ErrorKind, FastaReader, FastaRecord, FastqReader, FastqRecord, Format, PushSeqDecoder,
    PushSeqError, ReaderLimits,
};

fn push_all(
    input: &[u8],
    format: Format,
    limits: ReaderLimits,
    chunk_sz: usize,
) -> Result<usize, ErrorKind> {
    let mut dec = PushSeqDecoder::with_limits(format, limits);
    let mut count = 0usize;
    let mut cb = |_rec: &moonwater_seqio::Record| -> Result<(), ()> {
        count += 1;
        Ok(())
    };
    for c in input.chunks(chunk_sz.max(1)) {
        dec.push(c, &mut cb).map_err(|e| match e {
            PushSeqError::Seq(se) => se.kind(),
            PushSeqError::Callback(()) => unreachable!(),
        })?;
    }
    dec.finish(&mut cb).map_err(|e| match e {
        PushSeqError::Seq(se) => se.kind(),
        PushSeqError::Callback(()) => unreachable!(),
    })?;
    Ok(count)
}

#[test]
fn fasta_single_and_multiline_crlf_matches_lf_at_exact_limit() {
    // header "r1" (2) + seq "ACGT" (4) + "GG" (2) = 8 bytes
    let lf = b">r1\nACGT\nGG\n";
    let crlf = b">r1\r\nACGT\r\nGG\r\n";
    let eof_cr = b">r1\r\nACGT\r\nGG\r";
    let exact = ReaderLimits::new(8);
    let tight = ReaderLimits::new(7);

    let mut rec = FastaRecord::default();
    for src in [&lf[..], &crlf[..], &eof_cr[..]] {
        let mut r = FastaReader::with_limits(src, exact);
        assert!(r.read_record(&mut rec).unwrap());
        assert_eq!(rec.header, b"r1");
        assert_eq!(rec.seq, b"ACGTGG");
        assert!(!r.read_record(&mut rec).unwrap());
        for c in [1usize, 3, 5, src.len()] {
            assert_eq!(push_all(src, Format::Fasta, exact, c).unwrap(), 1, "c={c}");
        }
    }

    for src in [&lf[..], &crlf[..]] {
        let mut r = FastaReader::with_limits(src, tight);
        assert!(matches!(
            r.read_record(&mut rec).unwrap_err().kind(),
            ErrorKind::RecordTooLarge { limit: 7 }
        ));
        for c in [1usize, 4, src.len()] {
            assert!(matches!(
                push_all(src, Format::Fasta, tight, c),
                Err(ErrorKind::RecordTooLarge { limit: 7 })
            ));
        }
    }

    // `cap` + `\r` + `X` + `\n` must fail closed.
    let cr_x = b">r1\r\nACGT\r\nGG\rX\n";
    let mut r = FastaReader::with_limits(cr_x.as_slice(), exact);
    assert!(matches!(
        r.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::RecordTooLarge { limit: 8 }
    ));
    for c in [1usize, 6, cr_x.len()] {
        assert!(matches!(
            push_all(cr_x, Format::Fasta, exact, c),
            Err(ErrorKind::RecordTooLarge { limit: 8 })
        ));
    }

    // Double `\r\r\n` at exact cap must fail closed.
    let double_cr = b">r1\r\nACGT\r\nGG\r\r\n";
    let mut r2 = FastaReader::with_limits(double_cr.as_slice(), exact);
    assert!(matches!(
        r2.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::RecordTooLarge { limit: 8 }
    ));
    for c in [1usize, 6, double_cr.len()] {
        assert!(matches!(
            push_all(double_cr, Format::Fasta, exact, c),
            Err(ErrorKind::RecordTooLarge { limit: 8 })
        ));
    }
}

#[test]
fn fastq_crlf_matches_lf_at_exact_limit_and_split_crlf() {
    // header "r1" (2) + seq "ACGT" (4) + qual "IIII" (4) = 10 bytes
    let lf = b"@r1\nACGT\n+\nIIII\n";
    let crlf = b"@r1\r\nACGT\r\n+\r\nIIII\r\n";
    let exact = ReaderLimits::new(10);
    let tight = ReaderLimits::new(9);

    let mut rec = FastqRecord::default();
    for src in [&lf[..], &crlf[..]] {
        let mut r = FastqReader::with_limits(src, exact);
        assert!(r.read_record(&mut rec).unwrap());
        assert_eq!(rec.seq, b"ACGT");
        assert_eq!(rec.qual, b"IIII");
        for c in [1usize, 3, 5, src.len()] {
            assert_eq!(push_all(src, Format::Fastq, exact, c).unwrap(), 1, "c={c}");
        }
        let mut rt = FastqReader::with_limits(src, tight);
        assert!(matches!(
            rt.read_record(&mut rec).unwrap_err().kind(),
            ErrorKind::RecordTooLarge { limit: 9 }
        ));
        for c in [1usize, 4, src.len()] {
            assert!(matches!(
                push_all(src, Format::Fastq, tight, c),
                Err(ErrorKind::RecordTooLarge { limit: 9 })
            ));
        }
    }

    // `cap` + `\rX\n` on quality line rejected.
    let cr_x = b"@r1\r\nACGT\r\n+\r\nIIII\rX\n";
    let mut r = FastqReader::with_limits(cr_x.as_slice(), exact);
    assert!(matches!(
        r.read_record(&mut rec).unwrap_err().kind(),
        ErrorKind::RecordTooLarge { limit: 10 }
    ));
    for c in [1usize, 7, cr_x.len()] {
        assert!(matches!(
            push_all(cr_x, Format::Fastq, exact, c),
            Err(ErrorKind::RecordTooLarge { limit: 10 })
        ));
    }
}
