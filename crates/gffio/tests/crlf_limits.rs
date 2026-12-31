//! LF/CRLF `max_line_bytes` parity tests for `moonwater-gffio`.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Read};

use moonwater_gffio::{ErrorKind, Format, GffReader, GffRecord, Limits};

struct OneByteBufRead<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Read for OneByteBufRead<'a> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<'a> BufRead for OneByteBufRead<'a> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.data.len() {
            Ok(&[])
        } else {
            Ok(&self.data[self.pos..self.pos + 1])
        }
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
    }
}

#[test]
fn crlf_max_line_bytes_matches_lf_including_split_crlf_and_rejects_extra_bytes() {
    let row = b"chr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=g1";
    let cap = row.len();
    let exact = Limits::new(cap, 100);
    let tight = Limits::new(cap - 1, 100);

    let mut lf = row.to_vec();
    lf.push(b'\n');
    let mut crlf = row.to_vec();
    crlf.extend_from_slice(b"\r\n");
    let mut eof_cr = row.to_vec();
    eof_cr.push(b'\r');

    let mut rec = GffRecord::default();
    for src in [&lf[..], &crlf[..], &eof_cr[..]] {
        let mut r = GffReader::with_limits(src, Format::Gff3, exact);
        assert!(r.read_record(&mut rec).unwrap());
        assert_eq!(rec.seqid, "chr1");
        assert!(!r.read_record(&mut rec).unwrap());

        let mut r1 =
            GffReader::with_limits(OneByteBufRead { data: src, pos: 0 }, Format::Gff3, exact);
        assert!(r1.read_record(&mut rec).unwrap());
        assert!(!r1.read_record(&mut rec).unwrap());
    }

    for src in [&lf[..], &crlf[..]] {
        let mut r = GffReader::with_limits(src, Format::Gff3, tight);
        assert_eq!(
            r.read_record(&mut rec).unwrap_err().kind(),
            ErrorKind::LineTooLong { limit: cap - 1 }
        );
    }

    let mut cr_x = row.to_vec();
    cr_x.extend_from_slice(b"\rX\n");
    assert_eq!(
        GffReader::with_limits(cr_x.as_slice(), Format::Gff3, exact)
            .read_record(&mut rec)
            .unwrap_err()
            .kind(),
        ErrorKind::LineTooLong { limit: cap }
    );
    assert_eq!(
        GffReader::with_limits(
            OneByteBufRead {
                data: &cr_x,
                pos: 0
            },
            Format::Gff3,
            exact
        )
        .read_record(&mut rec)
        .unwrap_err()
        .kind(),
        ErrorKind::LineTooLong { limit: cap }
    );

    let mut double_cr = row.to_vec();
    double_cr.extend_from_slice(b"\r\r\n");
    assert_eq!(
        GffReader::with_limits(double_cr.as_slice(), Format::Gff3, exact)
            .read_record(&mut rec)
            .unwrap_err()
            .kind(),
        ErrorKind::LineTooLong { limit: cap }
    );
}
