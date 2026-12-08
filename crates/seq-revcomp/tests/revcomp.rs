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
