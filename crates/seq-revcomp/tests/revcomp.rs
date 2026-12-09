//! Conformance, involution, and edge-case tests for `moonwater.seq-revcomp` v0.1.0.

use std::io::BufReader;

use moonwater_seq_revcomp::{
    complement_byte, parse_config, revcomp_sequences, Alphabet, Config, Error, Format, Limits,
    RevCompReport, UnknownBytePolicy,
};

fn run_revcomp(input: &[u8], config: &Config) -> (Vec<u8>, RevCompReport) {
    let mut out = Vec::new();
    let report = revcomp_sequences(input, &mut out, config, &Limits::default()).unwrap();

    // Verify 1-byte BufReader chunk invariance on every test input.
    let mut out_1b = Vec::new();
    let report_1b = revcomp_sequences(
        BufReader::with_capacity(1, input),
        &mut out_1b,
        config,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out, out_1b, "1-byte BufReader diverged from slice input");
    assert_eq!(report, report_1b);

    (out, report)
}

#[test]
fn iupac_complement_is_an_exact_involution_for_dna_and_rna() {
    let dna_symbols = b"ACGTRYSWKMBDHVNacgtryswkmbdhvn";
    for &b in dna_symbols {
        let comp = complement_byte(b, Alphabet::Dna).expect("DNA IUPAC symbol");
        assert_eq!(
            complement_byte(comp, Alphabet::Dna),
            Some(b),
            "DNA complement not involutive for {}",
            b as char
        );
        assert_eq!(b.is_ascii_uppercase(), comp.is_ascii_uppercase());
    }
    assert_eq!(complement_byte(b'U', Alphabet::Dna), None);
    assert_eq!(complement_byte(b'u', Alphabet::Dna), None);
    assert_eq!(complement_byte(b'-', Alphabet::Dna), None);

    let rna_symbols = b"ACGURYSWKMBDHVNacguryswkmbdhvn";
    for &b in rna_symbols {
        let comp = complement_byte(b, Alphabet::Rna).expect("RNA IUPAC symbol");
        assert_eq!(
            complement_byte(comp, Alphabet::Rna),
            Some(b),
            "RNA complement not involutive for {}",
            b as char
        );
        assert_eq!(b.is_ascii_uppercase(), comp.is_ascii_uppercase());
    }
    assert_eq!(complement_byte(b'T', Alphabet::Rna), None);
    assert_eq!(complement_byte(b't', Alphabet::Rna), None);
}

#[test]
fn hand_derived_dna_and_rna_fasta_and_fastq() {
    let dna_fa = b">dna_all_upper\nACGTRYSWKMBDHVN\n>dna_mixed_case\nAaCcGgTtRrYySsWwKkMmBbDdHhVvNn\n>empty_seq\n";
    let cfg_dna = Config::default();
    let (out, report) = run_revcomp(dna_fa, &cfg_dna);
    assert_eq!(
        report,
        RevCompReport {
            records: 3,
            bases: 45
        }
    );
    assert_eq!(
        out,
        b">dna_all_upper\nNBDHVKMWSRYACGT\n>dna_mixed_case\nnNbBdDhHvVkKmMwWsSrRyYaAcCgGtT\n>empty_seq\n"
    );

    let rna_fa = b">rna_1\r\nAUGC\r\nry\r\n";
    let cfg_rna = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Rna,
        unknown_byte_policy: UnknownBytePolicy::Reject,
        line_width: 4,
    };
    let (out_rna, rep_rna) = run_revcomp(rna_fa, &cfg_rna);
    assert_eq!(
        rep_rna,
        RevCompReport {
            records: 1,
            bases: 6
        }
    );
    assert_eq!(out_rna, b">rna_1\nryGC\nAU\n");

    let fq = b"@read_1 lane=1\r\nAACGt\r\n+read_1 lane=1\r\n!#$%&\r\n@read_2 empty\n\n+\n\n@read_3\nGGCCAT\n+\n@BCDEF\n";
    let cfg_fq = Config {
        format: Format::Fastq,
        alphabet: Alphabet::Dna,
        unknown_byte_policy: UnknownBytePolicy::Reject,
        line_width: 0,
    };
    let (out_fq, rep_fq) = run_revcomp(fq, &cfg_fq);
    assert_eq!(
        rep_fq,
        RevCompReport {
            records: 3,
            bases: 11
        }
    );
    assert_eq!(
        out_fq,
        b"@read_1 lane=1\naCGTT\n+\n&%$#!\n@read_2 empty\n\n+\n\n@read_3\nATGGCC\n+\nFEDCB@\n"
    );
}

#[test]
fn handles_empty_input_and_unknown_byte_policies() {
    let (out, rep) = run_revcomp(b"", &Config::default());
    assert!(out.is_empty());
    assert_eq!(
        rep,
        RevCompReport {
            records: 0,
            bases: 0
        }
    );

    // DNA rejects U with exact record index and 0-based position.
    let err = revcomp_sequences(
        &b">ok\nACGT\n>bad\nACGUACGT\n"[..],
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidAlphabetByte {
            alphabet: Alphabet::Dna,
            byte: b'U',
            record: 1,
            position: 3,
        }
    ));

    // Keep policy preserves non-IUPAC bytes unchanged while reversing order.
    let keep_cfg = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Dna,
        unknown_byte_policy: UnknownBytePolicy::Keep,
        line_width: 0,
    };
    let (out_keep, _) = run_revcomp(b">gapped\nAC-G.T*\n", &keep_cfg);
    assert_eq!(out_keep, b">gapped\n*A.C-GT\n");
}

#[test]
fn randomized_involution_property_for_fasta_and_fastq() {
    let dna_alpha = b"ACGTRYSWKMBDHVNacgtryswkmbdhvn";
    let rna_alpha = b"ACGURYSWKMBDHVNacguryswkmbdhvn";
    let mut seed: u64 = 0x517cc1b727220a95;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for trial in 0..150 {
        let is_fastq = trial % 2 == 1;
        let alphabet = if trial % 3 == 0 {
            Alphabet::Rna
        } else {
            Alphabet::Dna
        };
        let alpha = match alphabet {
            Alphabet::Dna => dna_alpha,
            Alphabet::Rna => rna_alpha,
        };
        let n_records = (next_u64() % 6) as usize;
        let mut input = Vec::new();
        for rec_idx in 0..n_records {
            let len = (next_u64() % 40) as usize;
            let mut seq = Vec::with_capacity(len);
            let mut qual = Vec::with_capacity(len);
            for _ in 0..len {
                seq.push(alpha[(next_u64() as usize) % alpha.len()]);
                qual.push(0x21 + ((next_u64() % 93) as u8));
            }
            if is_fastq {
                input.extend_from_slice(format!("@r{trial}_{rec_idx}\n").as_bytes());
                input.extend_from_slice(&seq);
                input.extend_from_slice(b"\n+\n");
                input.extend_from_slice(&qual);
                input.push(b'\n');
            } else {
                input.extend_from_slice(format!(">s{trial}_{rec_idx}\n").as_bytes());
                if !seq.is_empty() {
                    input.extend_from_slice(&seq);
                    input.push(b'\n');
                }
            }
        }

        let cfg = Config {
            format: if is_fastq {
                Format::Fastq
            } else {
                Format::Fasta
            },
            alphabet,
            unknown_byte_policy: UnknownBytePolicy::Reject,
            line_width: 0,
        };
        let (once, _) = run_revcomp(&input, &cfg);
        let (twice, _) = run_revcomp(&once, &cfg);
        assert_eq!(twice, input, "involution failed on trial {trial}");
    }
}

#[test]
fn rejects_invalid_config_and_compressed_input() {
    // Valid JSON config
    let cfg = parse_config(
        br#"{"format":"fasta","alphabet":"rna","unknownBytePolicy":"keep","lineWidth":80}"#,
    )
    .unwrap();
    assert_eq!(cfg.format, Format::Fasta);
    assert_eq!(cfg.alphabet, Alphabet::Rna);
    assert_eq!(cfg.unknown_byte_policy, UnknownBytePolicy::Keep);
    assert_eq!(cfg.line_width, 80);

    // FASTQ with lineWidth > 0 rejected
    assert!(parse_config(
        br#"{"format":"fastq","alphabet":"dna","unknownBytePolicy":"reject","lineWidth":60}"#
    )
    .is_err());

    // Unknown field, missing field, duplicate field, bad enum rejected
    assert!(parse_config(br#"{}"#).is_err());
    assert!(parse_config(
        br#"{"format":"fasta","alphabet":"protein","unknownBytePolicy":"reject","lineWidth":0}"#
    )
    .is_err());
    assert!(parse_config(
        br#"{"format":"fasta","alphabet":"dna","unknownBytePolicy":"ignore","lineWidth":0}"#
    )
    .is_err());
    assert!(parse_config(
        br#"{"format":"fasta","alphabet":"dna","unknownBytePolicy":"reject","lineWidth":0,"extra":1}"#
    )
    .is_err());

    // Compressed input rejected via moonwater-seqio
    let gz: &[u8] = b"\x1f\x8b\x08\x00hello";
    assert!(
        revcomp_sequences(gz, &mut Vec::new(), &Config::default(), &Limits::default()).is_err()
    );
}

fn make_multi_batch_revcomp_input(
    format: Format,
    alphabet: Alphabet,
    with_unknown: bool,
    crlf: bool,
) -> Vec<u8> {
    let alpha: &[u8] = match (alphabet, with_unknown) {
        (Alphabet::Dna, false) => b"ACGTRYSWKMBDHVNacgtryswkmbdhvn",
        (Alphabet::Dna, true) => b"ACGTRYSWKMBDHVNacgtryswkmbdhvn-.*",
        (Alphabet::Rna, false) => b"ACGURYSWKMBDHVNacguryswkmbdhvn",
        (Alphabet::Rna, true) => b"ACGURYSWKMBDHVNacguryswkmbdhvn-.*",
    };
    let nl: &[u8] = if crlf { b"\r\n" } else { b"\n" };
    let mut seed: u64 = 0x1319_8a2e_0370_7344;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    // >2.1 MiB across skewed record lengths to exercise many 256 KiB batches & reordering.
    let mut out = Vec::with_capacity(2_300_000);
    let mut rec_idx = 0usize;
    while out.len() < 2_150_000 {
        let len = match rec_idx % 250 {
            0 => 180_000,
            1 => 0,
            2 => 1,
            _ => 80 + (next_u64() % 300) as usize,
        };
        let mut seq = Vec::with_capacity(len);
        let mut qual = Vec::with_capacity(len);
        for _ in 0..len {
            seq.push(alpha[(next_u64() as usize) % alpha.len()]);
            if format == Format::Fastq {
                qual.push(0x21 + ((next_u64() % 93) as u8));
            }
        }
        match format {
            Format::Fasta => {
                out.extend_from_slice(format!(">contig_{rec_idx} len={len}").as_bytes());
                out.extend_from_slice(nl);
                if !seq.is_empty() {
                    out.extend_from_slice(&seq);
                    out.extend_from_slice(nl);
                }
            }
            Format::Fastq => {
                out.extend_from_slice(format!("@read_{rec_idx} len={len}").as_bytes());
                out.extend_from_slice(nl);
                out.extend_from_slice(&seq);
                out.extend_from_slice(nl);
                out.push(b'+');
                out.extend_from_slice(nl);
                out.extend_from_slice(&qual);
                out.extend_from_slice(nl);
            }
        }
        rec_idx += 1;
    }
    out
}

#[test]
fn parallel_threads_match_single_thread_bit_for_bit() {
    // threads = 0 must be rejected with InvalidConfig across all targets.
    let err0 = revcomp_sequences(
        &b">a\nACGT\n"[..],
        &mut Vec::new(),
        &Config::default(),
        &Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert!(matches!(err0, Error::InvalidConfig(_)));

    // Empty input across threads = 1, 2, 4, 8.
    let empty_cfg = Config::default();
    let mut empty_expected = Vec::new();
    let empty_rep = revcomp_sequences(
        &b""[..],
        &mut empty_expected,
        &empty_cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap();
    for threads in [2usize, 4, 8] {
        let mut out = Vec::new();
        let rep = revcomp_sequences(
            &b""[..],
            &mut out,
            &empty_cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap();
        assert_eq!(out, empty_expected);
        assert_eq!(rep, empty_rep);
    }

    // Matrix: FASTA unwrapped & wrapped (60), FASTQ (verifying quality reversal), DNA & RNA, Reject & Keep, CRLF.
    let cases = [
        (
            Format::Fasta,
            Alphabet::Dna,
            UnknownBytePolicy::Reject,
            0usize,
            false,
        ),
        (
            Format::Fasta,
            Alphabet::Dna,
            UnknownBytePolicy::Keep,
            60,
            true,
        ),
        (
            Format::Fastq,
            Alphabet::Dna,
            UnknownBytePolicy::Reject,
            0,
            false,
        ),
        (
            Format::Fastq,
            Alphabet::Rna,
            UnknownBytePolicy::Keep,
            0,
            true,
        ),
    ];

    for (format, alphabet, policy, line_width, crlf) in cases {
        let input = make_multi_batch_revcomp_input(
            format,
            alphabet,
            policy == UnknownBytePolicy::Keep,
            crlf,
        );
        let cfg = Config {
            format,
            alphabet,
            unknown_byte_policy: policy,
            line_width,
        };
        let mut expected_out = Vec::new();
        let expected_rep = revcomp_sequences(
            &input[..],
            &mut expected_out,
            &cfg,
            &Limits::default().with_threads(1),
        )
        .unwrap();

        for threads in [2usize, 4, 8] {
            let mut out = Vec::new();
            let rep = revcomp_sequences(
                &input[..],
                &mut out,
                &cfg,
                &Limits::default().with_threads(threads),
            )
            .unwrap();
            assert_eq!(
                rep, expected_rep,
                "report mismatch for threads={threads} cfg={cfg:?}"
            );
            assert_eq!(
                out, expected_out,
                "bytes mismatch for threads={threads} cfg={cfg:?}"
            );
        }
    }

    // 1-byte BufReader chunk invariance under threads = 4 (FASTQ with quality reversal).
    let fq = b"@r1\r\nAACGtRY\r\n+\r\n!#$%&'(\r\n@r2\nGGCCAT\n+\n@BCDEF\n";
    let fq_cfg = Config {
        format: Format::Fastq,
        alphabet: Alphabet::Dna,
        unknown_byte_policy: UnknownBytePolicy::Reject,
        line_width: 0,
    };
    let mut exp_fq = Vec::new();
    let exp_rep = revcomp_sequences(
        &fq[..],
        &mut exp_fq,
        &fq_cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap();
    let mut act_fq = Vec::new();
    let act_rep = revcomp_sequences(
        BufReader::with_capacity(1, &fq[..]),
        &mut act_fq,
        &fq_cfg,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(act_rep, exp_rep);
    assert_eq!(act_fq, exp_fq);
}

#[test]
fn parallel_error_precedence_matches_single_thread_across_batches() {
    let cfg = Config {
        format: Format::Fasta,
        alphabet: Alphabet::Dna,
        unknown_byte_policy: UnknownBytePolicy::Reject,
        line_width: 0,
    };
    let pad = "ACGT".repeat(80_000); // 320 KiB -> distinct 256 KiB batches

    // 1. Multiple InvalidAlphabetByte errors across distinct batches -> earliest record wins.
    let mut multi_err = Vec::new();
    multi_err.extend_from_slice(format!(">r0\n{pad}\n").as_bytes());
    multi_err.extend_from_slice(b">r1_first_bad\nACGUACGT\n");
    multi_err.extend_from_slice(format!(">r2\n{pad}\n").as_bytes());
    multi_err.extend_from_slice(b">r3_later_bad\nZACGT\n");

    let expected_err = revcomp_sequences(
        &multi_err[..],
        &mut Vec::new(),
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(
        expected_err,
        Error::InvalidAlphabetByte {
            alphabet: Alphabet::Dna,
            byte: b'U',
            record: 1,
            position: 3,
        }
    ));

    for threads in [2usize, 4, 8] {
        let actual_err = revcomp_sequences(
            &multi_err[..],
            &mut Vec::new(),
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(actual_err.to_string(), expected_err.to_string());
        assert!(matches!(
            actual_err,
            Error::InvalidAlphabetByte {
                alphabet: Alphabet::Dna,
                byte: b'U',
                record: 1,
                position: 3,
            }
        ));
    }

    // 2. InvalidAlphabetByte in earlier batch + SeqIo syntax error in later batch -> InvalidAlphabetByte wins.
    let mut alpha_before_io = Vec::new();
    alpha_before_io.extend_from_slice(format!(">r0\n{pad}\n").as_bytes());
    alpha_before_io.extend_from_slice(b">r1_bad_alpha\nACXGT\n");
    alpha_before_io.extend_from_slice(format!(">r2\n{pad}\n").as_bytes());
    alpha_before_io.extend_from_slice(b";illegal_comment_after_bad_alpha\nACGT\n");

    let exp_alpha = revcomp_sequences(
        &alpha_before_io[..],
        &mut Vec::new(),
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(
        exp_alpha,
        Error::InvalidAlphabetByte {
            byte: b'X',
            record: 1,
            position: 2,
            ..
        }
    ));
    for threads in [2usize, 4, 8] {
        let act = revcomp_sequences(
            &alpha_before_io[..],
            &mut Vec::new(),
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_alpha.to_string());
    }

    // 3. SeqIo syntax error in earlier batch + InvalidAlphabetByte later -> SeqIo error wins.
    let mut io_before_alpha = Vec::new();
    io_before_alpha.extend_from_slice(format!(">r0\n{pad}\n").as_bytes());
    io_before_alpha.extend_from_slice(b";illegal_comment_first\n>r1_bad_alpha\nACXGT\n");
    let exp_io = revcomp_sequences(
        &io_before_alpha[..],
        &mut Vec::new(),
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(exp_io, Error::SeqIo(_)));
    for threads in [2usize, 4, 8] {
        let act = revcomp_sequences(
            &io_before_alpha[..],
            &mut Vec::new(),
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_io.to_string());
    }
}
