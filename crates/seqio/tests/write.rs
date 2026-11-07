use std::io;
use std::num::NonZeroUsize;

use moonwater_seqio::{
    ErrorKind, FastaReader, FastaRecord, FastaWriter, FastqReader, FastqRecord, FastqWriter,
    LineWidth,
};

fn wrap(n: usize) -> LineWidth {
    LineWidth::Wrap(NonZeroUsize::new(n).unwrap())
}

fn fasta(width: LineWidth, records: &[(&str, &str)]) -> String {
    let mut w = FastaWriter::new(Vec::new(), width);
    for (h, s) in records {
        w.write_record(h.as_bytes(), s.as_bytes()).unwrap();
    }
    String::from_utf8(w.into_inner()).unwrap()
}

#[test]
fn fasta_wrapping() {
    let recs = [("a", "ACGTACGTAC"), ("b", "ACGT"), ("empty", "")];
    assert_eq!(
        fasta(LineWidth::Unwrapped, &recs),
        ">a\nACGTACGTAC\n>b\nACGT\n>empty\n"
    );
    assert_eq!(
        fasta(wrap(4), &recs),
        ">a\nACGT\nACGT\nAC\n>b\nACGT\n>empty\n"
    );
    assert_eq!(fasta(wrap(5), &recs[..1]), ">a\nACGTA\nCGTAC\n");
    assert_eq!(fasta(wrap(1), &[("x", "AC")]), ">x\nA\nC\n");
}

#[test]
fn fasta_writer_rejects_without_partial_output() {
    let mut w = FastaWriter::new(Vec::new(), LineWidth::Unwrapped);
    w.write_record(b"ok", b"AC").unwrap();
    let e = w.write_record(b"bad\nheader", b"AC").unwrap_err();
    assert_eq!(
        (e.kind(), e.record_index()),
        (ErrorKind::InvalidHeader, Some(1))
    );
    let e = w.write_record(b"bad\rheader", b"AC").unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidHeader);
    let e = w.write_record(b"s", b"AC GT").unwrap_err();
    assert_eq!(
        e.kind(),
        ErrorKind::InvalidSequenceByte {
            byte: b' ',
            column: 3
        }
    );
    assert_eq!(w.records_written(), 1);
    assert_eq!(w.into_inner(), b">ok\nAC\n");
}

#[test]
fn fastq_writer_output_and_validation() {
    let mut w = FastqWriter::new(Vec::new());
    w.write(&FastqRecord::new("r1 x", "ACGT", "II#!")).unwrap();
    w.write(&FastqRecord::new("e", "", "")).unwrap();
    for (seq, qual, want) in [
        (
            &b"AC"[..],
            &b"I"[..],
            ErrorKind::LengthMismatch {
                sequence: 2,
                quality: 1,
            },
        ),
        (
            b"AC",
            b"I ",
            ErrorKind::InvalidQualityByte {
                byte: b' ',
                column: 2,
            },
        ),
        (
            b"A\n",
            b"II",
            ErrorKind::InvalidSequenceByte {
                byte: b'\n',
                column: 2,
            },
        ),
    ] {
        assert_eq!(w.write_record(b"r", seq, qual).unwrap_err().kind(), want);
    }
    assert_eq!(
        w.write_record(b"r\n", b"A", b"I").unwrap_err().kind(),
        ErrorKind::InvalidHeader
    );
    assert_eq!(w.into_inner(), b"@r1 x\nACGT\n+\nII#!\n@e\n\n+\n\n");
}

struct FailingWriter;

impl io::Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn writer_io_errors_are_structured() {
    let mut w = FastaWriter::new(FailingWriter, LineWidth::Unwrapped);
    let e = w.write_record(b"a", b"AC").unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Io);
    assert_eq!(e.io_error().unwrap().kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(w.records_written(), 0);
}

#[test]
fn round_trip_through_writers() {
    let fa = vec![
        FastaRecord::new("one two", "ACGTNacgtn"),
        FastaRecord::new("", ""),
        FastaRecord::new("\u{e9}", "-*"),
    ];
    for width in [LineWidth::Unwrapped, wrap(1), wrap(3), wrap(60)] {
        let mut w = FastaWriter::new(Vec::new(), width);
        for r in &fa {
            w.write(r).unwrap();
        }
        let bytes = w.into_inner();
        let back: Vec<_> = FastaReader::new(&bytes[..])
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(back, fa);
    }

    let fq = vec![
        FastqRecord::new("r1", "ACGT", "IIII"),
        FastqRecord::new("r2", "", ""),
    ];
    let mut w = FastqWriter::new(Vec::new());
    for r in &fq {
        w.write(r).unwrap();
    }
    let bytes = w.into_inner();
    let back: Vec<_> = FastqReader::new(&bytes[..])
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(back, fq);
}
