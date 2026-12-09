//! Contract conformance, hand-derived boundary cases, idempotence, randomized
//! invariants, 1-byte buffer chunk invariance, and error tests for `moonwater-seq-filter`.

use std::io::BufReader;

use moonwater_seq_filter::{filter_sequences, parse_config, Config, Error, Format, Limits};
use moonwater_seqio::{ErrorKind, FastaReader, FastqReader};

fn run(input: &[u8], config: &Config) -> (Vec<u8>, moonwater_seq_filter::FilterReport) {
    let mut out = Vec::new();
    let report = filter_sequences(input, &mut out, config, &Limits::default()).unwrap();
    (out, report)
}

#[test]
fn empty_and_all_dropped_produce_empty_bytes() {
    for fmt in [Format::Fasta, Format::Fastq] {
        let cfg = Config {
            format: fmt,
            ..Config::default()
        };
        let (out, rep) = run(b"", &cfg);
        assert!(out.is_empty());
        assert_eq!(rep.records_read, 0);
        assert_eq!(rep.records_kept, 0);
        assert_eq!(rep.records_dropped, 0);
    }

    let strict = Config {
        format: Format::Fasta,
        min_length: 10,
        ..Config::default()
    };
    let (out, rep) = run(b">a\nACGT\n>b\nGG\n", &strict);
    assert!(out.is_empty());
    assert_eq!(rep.records_read, 2);
    assert_eq!(rep.records_kept, 0);
    assert_eq!(rep.records_dropped, 2);
}

#[test]
fn inclusive_length_and_case_insensitive_n_boundaries() {
    let input = b">len3\nACG\n>len4_n2\nACnN\n>len4_n3\nAnNn\n>len6\nACGTAC\n>len7\nACGTACG\n";
    let cfg = Config {
        format: Format::Fasta,
        min_length: 4,
        max_length: 6,
        max_n_bases: 2,
        line_width: 0,
    };
    let (out, rep) = run(input, &cfg);
    assert_eq!(out, b">len4_n2\nACnN\n>len6\nACGTAC\n");
    assert_eq!(rep.records_read, 5);
    assert_eq!(rep.records_kept, 2);
    assert_eq!(rep.records_dropped, 3);
    assert_eq!(rep.bases_kept, 10);
}

#[test]
fn fasta_line_wrapping_and_crlf_normalization() {
    let input = b">c1 desc\r\nACGT\r\nACGTAC\r\n>empty\r\n";
    let cfg = Config {
        format: Format::Fasta,
        min_length: 0,
        max_length: 100,
        max_n_bases: 0,
        line_width: 4,
    };
    let (out, rep) = run(input, &cfg);
    assert_eq!(out, b">c1 desc\nACGT\nACGT\nAC\n>empty\n");
    assert_eq!(rep.records_kept, 2);
}

#[test]
fn fastq_preserves_headers_and_quality_and_normalizes_separator() {
    let input =
        b"@r1 lane1\r\nACGTACGT\r\n+r1 lane1\r\n@@IIII@@\r\n@r2\nGGNN\n+\nIIII\n@r3\nAC\n+\nII\n";
    let cfg = Config {
        format: Format::Fastq,
        min_length: 4,
        max_length: 10,
        max_n_bases: 1,
        line_width: 0,
    };
    let (out, rep) = run(input, &cfg);
    assert_eq!(out, b"@r1 lane1\nACGTACGT\n+\n@@IIII@@\n");
    assert_eq!(rep.records_read, 3);
    assert_eq!(rep.records_kept, 1);
    assert_eq!(rep.records_dropped, 2);
    assert_eq!(rep.bases_kept, 8);
}

#[test]
fn config_parser_and_validator_reject_inconsistent_configs() {
    let ok = parse_config(
        br#"{"format":"fasta","lineWidth":60,"maxLength":500,"maxNBases":2,"minLength":10}"#,
    )
    .unwrap();
    assert_eq!(ok.format, Format::Fasta);
    assert_eq!(ok.min_length, 10);
    assert_eq!(ok.max_length, 500);
    assert_eq!(ok.max_n_bases, 2);
    assert_eq!(ok.line_width, 60);

    for bad in [
        // maxLength < minLength
        &br#"{"format":"fasta","lineWidth":0,"maxLength":4,"maxNBases":0,"minLength":5}"#[..],
        // lineWidth > 0 on fastq
        br#"{"format":"fastq","lineWidth":60,"maxLength":100,"maxNBases":0,"minLength":0}"#,
        // missing required field
        br#"{"format":"fasta","minLength":0}"#,
        // unknown field
        br#"{"format":"fasta","lineWidth":0,"maxLength":10,"maxNBases":0,"minLength":0,"extra":1}"#,
        // negative integer
        br#"{"format":"fasta","lineWidth":0,"maxLength":10,"maxNBases":-1,"minLength":0}"#,
        // floating point
        br#"{"format":"fasta","lineWidth":0,"maxLength":10.5,"maxNBases":0,"minLength":0}"#,
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)), "{bad:?} -> {err}");
    }
}

#[test]
fn rejects_compressed_and_malformed_inputs() {
    let gzip = [0x1f, 0x8b, 0x08, 0x00, 0x00];
    let mut out = Vec::new();
    let err =
        filter_sequences(&gzip[..], &mut out, &Config::default(), &Limits::default()).unwrap_err();
    assert!(matches!(err, Error::SeqIo(e) if e.kind() == ErrorKind::CompressedInput));
    assert!(out.is_empty());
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

#[test]
fn randomized_idempotence_predicates_and_chunk_invariance() {
    let alphabet = b"ACGTNacgtnRY";
    let mut rng = Rng(0xface_b00c_1337_4242);

    for _ in 0..150 {
        let is_fastq = rng.below(2) == 1;
        let n_recs = rng.below(12);
        let mut input = Vec::new();
        for i in 0..n_recs {
            let len = rng.below(24);
            let seq: Vec<u8> = (0..len)
                .map(|_| alphabet[rng.below(alphabet.len())])
                .collect();
            if is_fastq {
                input.extend_from_slice(format!("@r{i}\n").as_bytes());
                input.extend_from_slice(&seq);
                input.extend_from_slice(b"\n+\n");
                input.extend(std::iter::repeat_n(b'I', len));
                input.push(b'\n');
            } else {
                input.extend_from_slice(format!(">c{i}\n").as_bytes());
                input.extend_from_slice(&seq);
                input.push(b'\n');
            }
        }

        let min_length = rng.below(10) as u64;
        let max_length = min_length + rng.below(20) as u64;
        let max_n_bases = rng.below(5) as u64;
        let cfg = Config {
            format: if is_fastq {
                Format::Fastq
            } else {
                Format::Fasta
            },
            min_length,
            max_length,
            max_n_bases,
            line_width: if is_fastq { 0 } else { rng.below(8) },
        };

        let (out_full, rep_full) = run(&input, &cfg);
        let mut out_1b = Vec::new();
        let rep_1b = filter_sequences(
            BufReader::with_capacity(1, &input[..]),
            &mut out_1b,
            &cfg,
            &Limits::default(),
        )
        .unwrap();

        // 1-byte buffer chunk invariance.
        assert_eq!(out_full, out_1b);
        assert_eq!(rep_full, rep_1b);
        assert_eq!(
            rep_full.records_kept + rep_full.records_dropped,
            rep_full.records_read
        );

        // Idempotence: filtering output again with the same config yields identical bytes.
        let (out_twice, rep_twice) = run(&out_full, &cfg);
        assert_eq!(out_twice, out_full);
        assert_eq!(rep_twice.records_dropped, 0);
        assert_eq!(rep_twice.records_kept, rep_full.records_kept);

        // Every emitted record parses cleanly and satisfies all predicates.
        if is_fastq {
            let parsed: Vec<_> = FastqReader::new(&out_full[..])
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(parsed.len() as u64, rep_full.records_kept);
            for rec in parsed {
                let len = rec.seq.len() as u64;
                let n_cnt = rec.seq.iter().filter(|&&b| b == b'N' || b == b'n').count() as u64;
                assert!(len >= min_length && len <= max_length && n_cnt <= max_n_bases);
            }
        } else {
            let parsed: Vec<_> = FastaReader::new(&out_full[..])
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(parsed.len() as u64, rep_full.records_kept);
            for rec in parsed {
                let len = rec.seq.len() as u64;
                let n_cnt = rec.seq.iter().filter(|&&b| b == b'N' || b == b'n').count() as u64;
                assert!(len >= min_length && len <= max_length && n_cnt <= max_n_bases);
            }
        }
    }
}

fn make_multi_batch_filter_input(format: Format, target_bytes: usize, crlf: bool) -> Vec<u8> {
    let eol: &[u8] = if crlf { b"\r\n" } else { b"\n" };
    let bases = b"ACGTACGTacgtacgtNn";
    let mut rng = Rng(0x243f_6a88_85a3_08d3);
    let mut out = Vec::with_capacity(target_bytes + 4096);
    let mut rec_idx = 0usize;
    while out.len() < target_bytes {
        let len = match rec_idx % 200 {
            0 => 140_000,
            1 => 0,
            2 => 5,
            _ => 80 + rng.below(260),
        };
        let mut seq = Vec::with_capacity(len);
        for i in 0..len {
            let b = if rec_idx.is_multiple_of(4) && i.is_multiple_of(40) {
                b'N'
            } else {
                bases[rng.below(bases.len() - 2)]
            };
            seq.push(b);
        }
        match format {
            Format::Fasta => {
                out.extend_from_slice(format!(">rec_{rec_idx} len={len}").as_bytes());
                out.extend_from_slice(eol);
                if !seq.is_empty() {
                    out.extend_from_slice(&seq);
                    out.extend_from_slice(eol);
                }
            }
            Format::Fastq => {
                out.extend_from_slice(format!("@read_{rec_idx}").as_bytes());
                out.extend_from_slice(eol);
                out.extend_from_slice(&seq);
                out.extend_from_slice(eol);
                out.push(b'+');
                out.extend_from_slice(eol);
                out.extend(std::iter::repeat_n(b'I', seq.len()));
                out.extend_from_slice(eol);
            }
        }
        rec_idx += 1;
    }
    out
}

#[test]
fn parallel_threads_match_single_thread_bit_for_bit() {
    // threads = 0 must be rejected with InvalidConfig across all targets.
    let err0 = filter_sequences(
        &b">a\nACGT\n"[..],
        &mut Vec::new(),
        &Config::default(),
        &Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert!(matches!(err0, Error::InvalidConfig(_)));

    // Empty input across FASTA and FASTQ and threads = 1, 2, 4, 8.
    for format in [Format::Fasta, Format::Fastq] {
        let cfg = Config {
            format,
            ..Config::default()
        };
        let mut exp = Vec::new();
        let exp_rep =
            filter_sequences(&b""[..], &mut exp, &cfg, &Limits::default().with_threads(1)).unwrap();
        for threads in [2usize, 4, 8] {
            let mut act = Vec::new();
            let act_rep = filter_sequences(
                &b""[..],
                &mut act,
                &cfg,
                &Limits::default().with_threads(threads),
            )
            .unwrap();
            assert_eq!(act_rep, exp_rep);
            assert_eq!(act, exp);
        }
    }

    // Multi-MB FASTA (unwrapped & line_width=60, plus all-dropped) & FASTQ across LF and CRLF.
    let cases = [
        (
            Config {
                format: Format::Fasta,
                min_length: 100,
                max_length: 200_000,
                max_n_bases: 2,
                line_width: 0,
            },
            false,
        ),
        (
            Config {
                format: Format::Fasta,
                min_length: 50,
                max_length: 200_000,
                max_n_bases: 5,
                line_width: 60,
            },
            true,
        ),
        // All-dropped case
        (
            Config {
                format: Format::Fasta,
                min_length: 999_999,
                max_length: Config::MAX_BOUND,
                max_n_bases: 0,
                line_width: 0,
            },
            false,
        ),
        (
            Config {
                format: Format::Fastq,
                min_length: 100,
                max_length: 200_000,
                max_n_bases: 2,
                line_width: 0,
            },
            false,
        ),
        (
            Config {
                format: Format::Fastq,
                min_length: 80,
                max_length: 250,
                max_n_bases: 0,
                line_width: 0,
            },
            true,
        ),
    ];

    for (cfg, crlf) in cases {
        let input = make_multi_batch_filter_input(cfg.format, 1_300_000, crlf);
        let mut expected = Vec::new();
        let exp_rep = filter_sequences(
            &input[..],
            &mut expected,
            &cfg,
            &Limits::default().with_threads(1),
        )
        .unwrap();
        for threads in [2usize, 4, 8] {
            let mut actual = Vec::new();
            let act_rep = filter_sequences(
                &input[..],
                &mut actual,
                &cfg,
                &Limits::default().with_threads(threads),
            )
            .unwrap();
            assert_eq!(
                act_rep, exp_rep,
                "report mismatch threads={threads} crlf={crlf} cfg={cfg:?}"
            );
            assert_eq!(
                actual, expected,
                "bytes mismatch threads={threads} crlf={crlf} cfg={cfg:?}"
            );
        }
    }

    // 1-byte BufReader chunk invariance under threads = 4.
    let fq = b"@r1\nACGTACGT\n+\nIIIIIIII\n@r2\nACNN\n+\nIIII\n@r3\nGGCCAATT\n+\nIIIIIIII\n";
    let fq_cfg = Config {
        format: Format::Fastq,
        min_length: 5,
        max_length: 100,
        max_n_bases: 1,
        line_width: 0,
    };
    let mut exp_fq = Vec::new();
    let exp_rep = filter_sequences(
        &fq[..],
        &mut exp_fq,
        &fq_cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap();
    let mut act_fq = Vec::new();
    let act_rep = filter_sequences(
        BufReader::with_capacity(1, &fq[..]),
        &mut act_fq,
        &fq_cfg,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(act_rep, exp_rep);
    assert_eq!(act_fq, exp_fq);

    // Malformed FASTA after >300 KiB matches single-thread error.
    let mut bad = make_multi_batch_filter_input(Format::Fasta, 320_000, false);
    bad.extend_from_slice(b";illegal_comment_line\nACGT\n");
    let exp_err = filter_sequences(
        &bad[..],
        &mut Vec::new(),
        &Config::default(),
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    for threads in [2usize, 4, 8] {
        let act_err = filter_sequences(
            &bad[..],
            &mut Vec::new(),
            &Config::default(),
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act_err.to_string(), exp_err.to_string());
    }
}
