//! Parity, chunk-invariance (1 B / 13 B / 64 B / full), fixture, and
//! mutated-input differential tests comparing [`PushSeqDecoder`] against
//! [`FastaReader`] and [`FastqReader`].

use moonwater_seqio::{
    ErrorKind, FastaReader, FastqReader, Format, PushSeqDecoder, PushSeqError, ReaderLimits, Record,
};

type ErrInfo = (ErrorKind, Option<u64>, Option<u64>);
type Outcome = (Vec<Record>, Option<ErrInfo>);

fn run_pull(format: Format, input: &[u8], limits: ReaderLimits) -> Outcome {
    let mut records = Vec::new();
    match format {
        Format::Fasta => {
            for item in FastaReader::with_limits(input, limits) {
                match item {
                    Ok(r) => records.push(Record::Fasta(r)),
                    Err(e) => return (records, Some((e.kind(), e.line(), e.record_index()))),
                }
            }
        }
        Format::Fastq => {
            for item in FastqReader::with_limits(input, limits) {
                match item {
                    Ok(r) => records.push(Record::Fastq(r)),
                    Err(e) => return (records, Some((e.kind(), e.line(), e.record_index()))),
                }
            }
        }
    }
    (records, None)
}

fn run_push(format: Format, input: &[u8], limits: ReaderLimits, chunk_size: usize) -> Outcome {
    let mut decoder = PushSeqDecoder::with_limits(format, limits);
    let mut records = Vec::new();
    let mut on_rec = |rec: &Record| -> Result<(), ()> {
        records.push(rec.clone());
        Ok(())
    };

    if chunk_size == usize::MAX {
        if let Err(PushSeqError::Seq(e)) = decoder.push(input, &mut on_rec) {
            return (records, Some((e.kind(), e.line(), e.record_index())));
        }
    } else {
        for chunk in input.chunks(chunk_size) {
            if let Err(PushSeqError::Seq(e)) = decoder.push(chunk, &mut on_rec) {
                return (records, Some((e.kind(), e.line(), e.record_index())));
            }
        }
    }

    match decoder.finish(&mut on_rec) {
        Ok(()) => {
            assert_eq!(decoder.records_read(), records.len() as u64);
            (records, None)
        }
        Err(PushSeqError::Seq(e)) => (records, Some((e.kind(), e.line(), e.record_index()))),
        Err(PushSeqError::Callback(())) => unreachable!(),
    }
}

fn assert_parity_all_chunks(label: &str, format: Format, input: &[u8], limits: ReaderLimits) {
    let expected = run_pull(format, input, limits);
    for chunk_size in [1usize, 13, 64, usize::MAX] {
        let actual = run_push(format, input, limits, chunk_size);
        assert_eq!(
            actual, expected,
            "PushSeqDecoder mismatch vs pull reader for `{label}` ({format:?}, chunk_size={chunk_size})"
        );
    }
}

#[test]
fn matches_pull_readers_across_all_seq_stats_and_seq_filter_fixtures() {
    let fixtures: &[(&str, Format, &[u8])] = &[
        (
            "seq-stats/empty.fa",
            Format::Fasta,
            include_bytes!("../../seq-stats/fixtures/empty.fa"),
        ),
        (
            "seq-stats/mixed-contigs.fa",
            Format::Fasta,
            include_bytes!("../../seq-stats/fixtures/mixed-contigs.fa"),
        ),
        (
            "seq-stats/sample-reads.fq",
            Format::Fastq,
            include_bytes!("../../seq-stats/fixtures/sample-reads.fq"),
        ),
        (
            "seq-stats/malformed-length.fq",
            Format::Fastq,
            include_bytes!("../../seq-stats/fixtures/malformed-length.fq"),
        ),
        (
            "seq-filter/contigs.fa",
            Format::Fasta,
            include_bytes!("../../seq-filter/fixtures/contigs.fa"),
        ),
        (
            "seq-filter/expected-contigs.fa",
            Format::Fasta,
            include_bytes!("../../seq-filter/fixtures/expected-contigs.fa"),
        ),
        (
            "seq-filter/reads.fq",
            Format::Fastq,
            include_bytes!("../../seq-filter/fixtures/reads.fq"),
        ),
        (
            "seq-filter/expected-reads.fq",
            Format::Fastq,
            include_bytes!("../../seq-filter/fixtures/expected-reads.fq"),
        ),
        (
            "seq-filter/malformed-length.fq",
            Format::Fastq,
            include_bytes!("../../seq-filter/fixtures/malformed-length.fq"),
        ),
    ];

    for &(name, format, data) in fixtures {
        assert_parity_all_chunks(name, format, data, ReaderLimits::default());
    }
}

#[test]
fn matches_pull_readers_on_edge_cases_limits_and_compressed_signatures() {
    let gzip: &[u8] = &[0x1f, 0x8b, 0x08, 0x00, 0x00];
    let bzip2: &[u8] = b"BZh91AY&SY";
    let zstd: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd, 0x00];
    let xz: &[u8] = &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00];

    let fasta_cases: &[(&str, &[u8], ReaderLimits)] = &[
        ("empty", b"", ReaderLimits::default()),
        ("blank_lines_only", b"\n\r\n\r", ReaderLimits::default()),
        ("bare_gt", b">", ReaderLimits::default()),
        ("header_no_nl", b">a desc", ReaderLimits::default()),
        (
            "crlf_no_final_nl",
            b">a\r\nAC\r\nGT\r\n>b\r\nTT",
            ReaderLimits::default(),
        ),
        (
            "empty_seq_and_headers",
            b">\n>x\n>y\nA\n",
            ReaderLimits::default(),
        ),
        (
            "text_before_header",
            b"ACGT\n>a\nAC\n",
            ReaderLimits::default(),
        ),
        ("blank_then_junk", b"\n\nnope\n", ReaderLimits::default()),
        (
            "comment_line",
            b">a\nAC\n;old comment\n",
            ReaderLimits::default(),
        ),
        (
            "invalid_seq_space",
            b">a\nAC\n>b\nAC GT\n",
            ReaderLimits::default(),
        ),
        ("lone_cr_mid_line", b">a\nAC\rGT\n", ReaderLimits::default()),
        ("gzip_sig", gzip, ReaderLimits::default()),
        ("bzip2_sig", bzip2, ReaderLimits::default()),
        ("zstd_sig", zstd, ReaderLimits::default()),
        ("xz_sig", xz, ReaderLimits::default()),
        (
            "limit_ok_and_fail",
            b">a\nACG\nTA\n>b\nACGTACGTAC\n",
            ReaderLimits::new(8),
        ),
        ("limit_crlf_edge", b">a\r\nACGT\r\n", ReaderLimits::new(5)),
        ("limit_zero_blank_crlf", b"\r\n>a\n", ReaderLimits::new(0)),
    ];

    for &(label, data, limits) in fasta_cases {
        assert_parity_all_chunks(label, Format::Fasta, data, limits);
    }

    let fastq_cases: &[(&str, &[u8], ReaderLimits)] = &[
        ("empty", b"", ReaderLimits::default()),
        ("blank_only", b"\n\r\n", ReaderLimits::default()),
        (
            "basic_and_repeat_plus",
            b"@r1 lane=1\nACGT\n+\nIIII\n@r2\nNN\n+r2\n!~\n",
            ReaderLimits::default(),
        ),
        (
            "qual_starts_with_at",
            b"@r1\nAC\n+\n@@\n@r2\nG\n+\n@\n",
            ReaderLimits::default(),
        ),
        (
            "crlf_and_no_final_nl",
            b"\r\n@r1\r\nAC\r\n+\r\nII\r\n\n\n@r2\nG\n+\nI",
            ReaderLimits::default(),
        ),
        (
            "empty_seq_and_qual",
            b"@e\n\n+\n\n@f\nA\n+\nI\n",
            ReaderLimits::default(),
        ),
        (
            "empty_qual_trailing_cr_eof",
            b"@e\n\n+\n\r",
            ReaderLimits::default(),
        ),
        ("trunc_hdr_only", b"@r1", ReaderLimits::default()),
        ("trunc_after_hdr", b"@r1\n", ReaderLimits::default()),
        ("trunc_mid_seq", b"@r1\nACGT", ReaderLimits::default()),
        ("trunc_after_seq", b"@r1\nACGT\n", ReaderLimits::default()),
        ("trunc_mid_sep", b"@r1\nACGT\n+", ReaderLimits::default()),
        (
            "trunc_after_sep",
            b"@r1\nACGT\n+\n",
            ReaderLimits::default(),
        ),
        ("bad_sep_no_nl", b"@r1\nACGT\n-", ReaderLimits::default()),
        (
            "bad_sep_mismatch",
            b"@r1\nAC\n+r2\nII\n",
            ReaderLimits::default(),
        ),
        (
            "bad_sep_overlong",
            b"@r1\nAC\n+r1-and-a-much-longer-name\nII\n",
            ReaderLimits::default(),
        ),
        (
            "len_mismatch",
            b"@r1\nACGT\n+\nIII\n",
            ReaderLimits::default(),
        ),
        ("invalid_seq_mid_eof", b"@r1\nA C", ReaderLimits::default()),
        (
            "invalid_qual",
            b"@r1\nACG\n+\nI I\n",
            ReaderLimits::default(),
        ),
        (
            "missing_hdr_after_rec",
            b"@r1\nAC\n+\nII\nAC\n",
            ReaderLimits::default(),
        ),
        ("gzip_sig", gzip, ReaderLimits::default()),
        ("xz_sig", xz, ReaderLimits::default()),
        (
            "record_limit",
            b"@r\nACGT\n+\nIIII\n@r\nACGTA\n+\nIIIII\n",
            ReaderLimits::new(10),
        ),
    ];

    for &(label, data, limits) in fastq_cases {
        assert_parity_all_chunks(label, Format::Fastq, data, limits);
    }
}

#[test]
fn record_helpers_and_after_error_and_callback_abort() {
    let mut dec = PushSeqDecoder::new(Format::Fastq);
    let mut seen = Vec::new();
    let mut cb = |rec: &Record| -> Result<(), &'static str> {
        seen.push((
            rec.id().to_vec(),
            rec.description().map(|d| d.to_vec()),
            rec.seq().to_vec(),
            rec.qual().map(|q| q.to_vec()),
        ));
        if seen.len() == 1 {
            return Err("abort_first");
        }
        Ok(())
    };
    let err = dec
        .push(b"@r1 desc here\nACGT\n+\nIIII\n@r2\nGG\n+\nJJ\n", &mut cb)
        .unwrap_err();
    match err {
        PushSeqError::Callback("abort_first") => {}
        other => panic!("expected callback error, got {other:?}"),
    }
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, b"r1");
    assert_eq!(seen[0].1.as_deref(), Some(&b"desc here"[..]));
    assert_eq!(seen[0].2, b"ACGT");
    assert_eq!(seen[0].3.as_deref(), Some(&b"IIII"[..]));

    // After any error, decoder refuses further push/finish with AfterError.
    let mut noop = |_: &Record| -> Result<(), ()> { Ok(()) };
    match dec.push(b"@r3\nA\n+\nI\n", &mut noop).unwrap_err() {
        PushSeqError::Seq(e) => assert_eq!(e.kind(), ErrorKind::AfterError),
        other => panic!("expected AfterError, got {other:?}"),
    }
    match dec.finish(&mut noop).unwrap_err() {
        PushSeqError::Seq(e) => assert_eq!(e.kind(), ErrorKind::AfterError),
        other => panic!("expected AfterError, got {other:?}"),
    }
}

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

#[test]
fn mutated_inputs_match_pull_readers_across_all_chunk_sizes() {
    let fasta_seed: &[u8] = b">a desc\nACGT\nAC\n\n>b\r\nGG\n>c\n";
    let fastq_seed: &[u8] = b"@r1\nACGT\n+\nIIII\n@r2\nAC\n+r2\n!!\n";
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    let limits = ReaderLimits::new(24);

    for i in 0..2_000 {
        let fa = mutate(&mut rng, fasta_seed);
        let expected = run_pull(Format::Fasta, &fa, limits);
        for chunk_size in [1usize, 13, 64, usize::MAX] {
            let actual = run_push(Format::Fasta, &fa, limits, chunk_size);
            assert_eq!(
                actual, expected,
                "FASTA mutated mismatch at iter={i}, chunk_size={chunk_size}, input={fa:?}"
            );
        }

        let fq = mutate(&mut rng, fastq_seed);
        let expected = run_pull(Format::Fastq, &fq, limits);
        for chunk_size in [1usize, 13, 64, usize::MAX] {
            let actual = run_push(Format::Fastq, &fq, limits, chunk_size);
            assert_eq!(
                actual, expected,
                "FASTQ mutated mismatch at iter={i}, chunk_size={chunk_size}, input={fq:?}"
            );
        }
    }
}
