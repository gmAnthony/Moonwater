//! Dependency-free randomized tests. These are a stand-in until a fuzzing
//! harness is approved (Constitution, Articles 2 and 10). The generator is a
//! fixed-seed xorshift, so every run checks the same cases.

use std::io::{self, BufRead, BufReader, Read};
use std::num::NonZeroUsize;

use moonwater_seqio::{
    ErrorKind, FastaReader, FastaRecord, FastaWriter, FastqReader, FastqRecord, FastqWriter,
    LineWidth, ReaderLimits,
};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn graphic(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| 0x21 + self.below(94) as u8).collect()
    }
    fn header(&mut self) -> Vec<u8> {
        let len = self.below(12);
        (0..len)
            .map(|_| match self.below(10) {
                0 => b' ',
                1 => b'\t',
                2 => 0x80 + self.below(128) as u8,
                _ => 0x21 + self.below(94) as u8,
            })
            .collect()
    }
}

fn random_fasta(rng: &mut Rng) -> Vec<FastaRecord> {
    (0..rng.below(6))
        .map(|_| {
            let len = rng.below(200);
            let mut seq = rng.graphic(len);
            // '>' and ';' are fine mid-line; keep them out of line starts by
            // replacing them everywhere, since wrapping moves line starts.
            for b in &mut seq {
                if *b == b'>' || *b == b';' {
                    *b = b'N';
                }
            }
            FastaRecord {
                header: rng.header(),
                seq,
            }
        })
        .collect()
}

#[test]
fn fasta_round_trip_with_layout_noise() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..500 {
        let records = random_fasta(&mut rng);
        let width = match rng.below(4) {
            0 => LineWidth::Unwrapped,
            _ => LineWidth::Wrap(NonZeroUsize::new(1 + rng.below(80)).unwrap()),
        };
        let mut w = FastaWriter::new(Vec::new(), width);
        for r in &records {
            w.write(r).unwrap();
        }
        let clean = w.into_inner();

        // Add CRLF endings and blank lines, which readers must ignore.
        let mut noisy = Vec::new();
        for line in clean.split_inclusive(|&b| b == b'\n') {
            if rng.below(5) == 0 {
                noisy.extend_from_slice(b"\n");
            }
            if rng.below(2) == 0 {
                noisy.extend_from_slice(&line[..line.len() - 1]);
                noisy.extend_from_slice(b"\r\n");
            } else {
                noisy.extend_from_slice(line);
            }
        }
        if rng.below(2) == 0 && noisy.last() == Some(&b'\n') {
            noisy.pop();
            if noisy.last() == Some(&b'\r') {
                noisy.pop();
            }
        }

        let cap = 1 + rng.below(16);
        let back: Vec<_> = FastaReader::new(BufReader::with_capacity(cap, &noisy[..]))
            .collect::<Result<_, _>>()
            .unwrap_or_else(|e| panic!("{e} on {:?}", String::from_utf8_lossy(&noisy)));
        assert_eq!(back, records);
    }
}

#[test]
fn fastq_round_trip() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _ in 0..500 {
        let records: Vec<_> = (0..rng.below(6))
            .map(|_| {
                let len = rng.below(150);
                FastqRecord {
                    header: rng.header(),
                    seq: rng.graphic(len),
                    qual: rng.graphic(len),
                }
            })
            .collect();
        let mut w = FastqWriter::new(Vec::new());
        for r in &records {
            w.write(r).unwrap();
        }
        let bytes = w.into_inner();
        let cap = 1 + rng.below(16);
        let back: Vec<_> = FastqReader::new(BufReader::with_capacity(cap, &bytes[..]))
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(back, records);
    }
}

fn mutate(rng: &mut Rng, base: &[u8]) -> Vec<u8> {
    let mut v = base.to_vec();
    for _ in 0..1 + rng.below(4) {
        let pos = if v.is_empty() {
            0
        } else {
            rng.below(v.len() + 1)
        };
        let interesting = [
            b'\n', b'\r', b'>', b'@', b'+', b';', b' ', 0x00, 0x1f, 0x8b, 0xff,
        ];
        let byte = if rng.below(2) == 0 {
            interesting[rng.below(interesting.len())]
        } else {
            rng.below(256) as u8
        };
        match rng.below(3) {
            0 => v.insert(pos, byte),
            1 if pos < v.len() => v[pos] = byte,
            _ if pos < v.len() => {
                v.remove(pos);
            }
            _ => v.push(byte),
        }
    }
    v
}

/// Every mutated input must end in records or one structured error, never a
/// panic, and the result must not depend on the reader's buffer size.
#[test]
fn mutated_inputs_never_panic_and_are_buffer_independent() {
    let fasta_seed: &[u8] = b">a desc\nACGT\nAC\n\n>b\r\nGG\n>c\n";
    let fastq_seed: &[u8] = b"@r1\nACGT\n+\nIIII\n@r2\nAC\n+r2\n!!\n";
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    let limits = ReaderLimits::new(24);
    for _ in 0..5000 {
        let fa = mutate(&mut rng, fasta_seed);
        let a: Vec<_> = FastaReader::with_limits(&fa[..], limits)
            .map(|r| r.map_err(|e| (e.kind(), e.line())))
            .collect();
        let b: Vec<_> = FastaReader::with_limits(BufReader::with_capacity(1, &fa[..]), limits)
            .map(|r| r.map_err(|e| (e.kind(), e.line())))
            .collect();
        assert_eq!(a, b, "{fa:?}");
        assert!(a.iter().filter(|r| r.is_err()).count() <= 1);

        let fq = mutate(&mut rng, fastq_seed);
        let a: Vec<_> = FastqReader::with_limits(&fq[..], limits)
            .map(|r| r.map_err(|e| (e.kind(), e.line())))
            .collect();
        let b: Vec<_> = FastqReader::with_limits(BufReader::with_capacity(1, &fq[..]), limits)
            .map(|r| r.map_err(|e| (e.kind(), e.line())))
            .collect();
        assert_eq!(a, b, "{fq:?}");
        assert!(a.iter().filter(|r| r.is_err()).count() <= 1);

        let mut c = Vec::new();
        let c_res = FastqReader::with_limits(&fq[..], limits).try_for_each_record(|rf| {
            c.push(Ok(rf.to_owned()));
            Ok::<(), moonwater_seqio::Error>(())
        });
        if let Err(e) = c_res {
            c.push(Err((e.kind(), e.line())));
        }
        assert_eq!(a, c, "try_for_each_record whole mismatch on {fq:?}");

        let mut d = Vec::new();
        let d_res = FastqReader::with_limits(BufReader::with_capacity(1, &fq[..]), limits)
            .try_for_each_record(|rf| {
                d.push(Ok(rf.to_owned()));
                Ok::<(), moonwater_seqio::Error>(())
            });
        if let Err(e) = d_res {
            d.push(Err((e.kind(), e.line())));
        }
        assert_eq!(a, d, "try_for_each_record 1B mismatch on {fq:?}");
    }
}

/// Fails with `Interrupted` before every successful read, then with a real
/// error once the data runs out if `fail_at_end` is set.
struct Flaky<'a> {
    data: &'a [u8],
    interrupt_next: bool,
    fail_at_end: bool,
}

impl Read for Flaky<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.interrupt_next {
            self.interrupt_next = false;
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.interrupt_next = true;
        if self.data.is_empty() && self.fail_at_end {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "disk went away",
            ));
        }
        let n = buf.len().min(self.data.len()).min(3);
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}

fn flaky(data: &[u8], fail_at_end: bool) -> impl BufRead + '_ {
    BufReader::with_capacity(
        4,
        Flaky {
            data,
            interrupt_next: true,
            fail_at_end,
        },
    )
}

#[test]
fn interrupted_reads_are_retried() {
    let input = b">a\nACGT\nAC\n>b\nG\n";
    let got: Vec<_> = FastaReader::new(flaky(input, false))
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        got,
        vec![FastaRecord::new("a", "ACGTAC"), FastaRecord::new("b", "G")]
    );
}

#[test]
fn io_errors_are_structured_and_stop_iteration() {
    let input = b">a\nACGT\n";
    let mut r = FastaReader::new(flaky(input, true));
    let e = r.next().unwrap().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Io);
    assert_eq!(e.io_error().unwrap().kind(), io::ErrorKind::UnexpectedEof);
    assert!(r.next().is_none());
}
