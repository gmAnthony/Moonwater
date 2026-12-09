//! Conformance and property tests for `moonwater.fastq-pair-check` v0.1.0.

use std::io::BufReader;

use moonwater_fastq_pair_check::{
    check_fastq_pairs, parse_config, Config, Error, IdMatching, Limits, MismatchKind,
    MismatchPolicy, PairMismatch, Port,
};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;

const SYNC_R1: &[u8] = include_bytes!("../fixtures/sync-r1.fq");
const SYNC_R2: &[u8] = include_bytes!("../fixtures/sync-r2.fq");
const EXPECTED_SYNC: &str = include_str!("../fixtures/expected-sync.json");

const MISMATCH_R1: &[u8] = include_bytes!("../fixtures/mismatch-r1.fq");
const MISMATCH_R2: &[u8] = include_bytes!("../fixtures/mismatch-r2.fq");
const EXPECTED_MISMATCH_REPORT: &str = include_str!("../fixtures/expected-mismatch-report.json");

const TRUNCATED_R2: &[u8] = include_bytes!("../fixtures/truncated-r2.fq");
const EXPECTED_TRUNCATED_REPORT: &str = include_str!("../fixtures/expected-truncated-report.json");

const INVALID_R1: &[u8] = include_bytes!("../fixtures/invalid-r1.fq");

#[test]
fn canonical_sync_fixture_matches_golden_and_succeeds_in_both_policies() {
    let report = check_fastq_pairs(
        SYNC_R1,
        SYNC_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(report.synchronized);
    assert_eq!(report.r1_records, 3);
    assert_eq!(report.r2_records, 3);
    assert_eq!(report.r1_bases, 15);
    assert_eq!(report.r2_bases, 15);
    assert_eq!(report.matched_pairs, 3);
    assert_eq!(report.mismatch_count, 0);
    assert_eq!(report.first_mismatch, None);
    assert_eq!(
        std::str::from_utf8(&report.to_canonical_json()).unwrap(),
        EXPECTED_SYNC.trim()
    );

    let reject_report = check_fastq_pairs(
        SYNC_R1,
        SYNC_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert!(reject_report.synchronized);
    assert_eq!(reject_report.mismatch_policy, MismatchPolicy::Reject);
    assert_eq!(reject_report.matched_pairs, 3);
}

#[test]
fn mismatch_fixture_reports_conservatively_and_rejects_fail_fast() {
    let report = check_fastq_pairs(
        MISMATCH_R1,
        MISMATCH_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(!report.synchronized);
    assert_eq!(report.r1_records, 3);
    assert_eq!(report.r2_records, 3);
    assert_eq!(report.matched_pairs, 1);
    assert_eq!(report.mismatch_count, 2);
    assert_eq!(
        report.first_mismatch,
        Some(PairMismatch {
            kind: MismatchKind::IdMismatch,
            record: 1,
            r1_id: Some("read_2/1".to_string()),
            r2_id: Some("read_3/2".to_string()),
        })
    );
    assert_eq!(
        std::str::from_utf8(&report.to_canonical_json()).unwrap(),
        EXPECTED_MISMATCH_REPORT.trim()
    );

    let err = check_fastq_pairs(
        MISMATCH_R1,
        MISMATCH_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    match err {
        Error::PairMismatch(m) => {
            assert_eq!(m.kind, MismatchKind::IdMismatch);
            assert_eq!(m.record, 1);
            assert_eq!(m.r1_id.as_deref(), Some("read_2/1"));
            assert_eq!(m.r2_id.as_deref(), Some("read_3/2"));
        }
        other => panic!("expected PairMismatch, got {other:?}"),
    }
}

#[test]
fn swapped_mate_suffixes_and_bare_suffixes_trigger_invalid_mate_suffix() {
    // R1 contains /2 and R2 contains /1 (completely swapped R1/R2 files).
    let r1 = b"@read_1/2\nACGT\n+\nIIII\n";
    let r2 = b"@read_1/1\nTGCA\n+\nIIII\n";
    let report = check_fastq_pairs(
        r1.as_slice(),
        r2.as_slice(),
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(!report.synchronized);
    assert_eq!(report.matched_pairs, 0);
    assert_eq!(report.mismatch_count, 1);
    assert_eq!(
        report.first_mismatch,
        Some(PairMismatch {
            kind: MismatchKind::InvalidMateSuffix,
            record: 0,
            r1_id: Some("read_1/2".to_string()),
            r2_id: Some("read_1/1".to_string()),
        })
    );

    // R1 has /1, R2 also has /1 (duplicated R1 passed to both ports!).
    let dup_r1 = b"@read_1/1\nACGT\n+\nIIII\n";
    let dup_report = check_fastq_pairs(
        dup_r1.as_slice(),
        dup_r1.as_slice(),
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        dup_report.first_mismatch.unwrap().kind,
        MismatchKind::InvalidMateSuffix
    );

    // Bare `/1` on R1 and `/2` on R2 have empty base ID before suffix -> invalid_mate_suffix!
    let bare_r1 = b"@/1\nACGT\n+\nIIII\n";
    let bare_r2 = b"@/2\nTGCA\n+\nIIII\n";
    let bare_report = check_fastq_pairs(
        bare_r1.as_slice(),
        bare_r2.as_slice(),
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(!bare_report.synchronized);
    assert_eq!(
        bare_report.first_mismatch.unwrap().kind,
        MismatchKind::InvalidMateSuffix
    );
}

#[test]
fn exact_vs_illumina_distinction_on_legacy_suffixes() {
    // Legacy `/1` and `/2` match under `illumina`, but fail as `id_mismatch` under `exact`.
    let report_exact = check_fastq_pairs(
        SYNC_R1,
        SYNC_R2,
        &Config::new(IdMatching::Exact, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(!report_exact.synchronized);
    assert_eq!(report_exact.matched_pairs, 1); // record 0 is Casava 1.8+ (same token before space)
    assert_eq!(report_exact.mismatch_count, 2); // records 1 and 2 have `/1` vs `/2`
    assert_eq!(
        report_exact.first_mismatch,
        Some(PairMismatch {
            kind: MismatchKind::IdMismatch,
            record: 1,
            r1_id: Some("SRR001.2/1".to_string()),
            r2_id: Some("SRR001.2/2".to_string()),
        })
    );

    // Under `exact`, identical tokens ending in `/1` match literally.
    let same = b"@read_1/1\nACGT\n+\nIIII\n";
    let same_exact = check_fastq_pairs(
        same.as_slice(),
        same.as_slice(),
        &Config::new(IdMatching::Exact, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(same_exact.synchronized);
    assert_eq!(same_exact.matched_pairs, 1);
}

#[test]
fn truncated_r2_and_truncated_r1_report_extra_records_and_reject_fail_fast() {
    // Truncated R2 (`r1_extra_records`)
    let report = check_fastq_pairs(
        SYNC_R1,
        TRUNCATED_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(!report.synchronized);
    assert_eq!(report.r1_records, 3);
    assert_eq!(report.r2_records, 1);
    assert_eq!(report.r1_bases, 15);
    assert_eq!(report.r2_bases, 5);
    assert_eq!(report.matched_pairs, 1);
    assert_eq!(report.mismatch_count, 2);
    assert_eq!(
        std::str::from_utf8(&report.to_canonical_json()).unwrap(),
        EXPECTED_TRUNCATED_REPORT.trim()
    );

    let rej_r1 = check_fastq_pairs(
        SYNC_R1,
        TRUNCATED_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    match rej_r1 {
        Error::PairMismatch(m) => {
            assert_eq!(m.kind, MismatchKind::R1ExtraRecords);
            assert_eq!(m.record, 1);
            assert_eq!(m.r1_id.as_deref(), Some("SRR001.2/1"));
            assert_eq!(m.r2_id, None);
        }
        other => panic!("expected R1ExtraRecords, got {other:?}"),
    }

    // Truncated R1 (`r2_extra_records`)
    let truncated_r1 = b"@INST:1:FC:1:1101:1000:2000 1:N:0:ATCG\nACGTA\n+\nIIIII\n";
    let report_r2 = check_fastq_pairs(
        truncated_r1.as_slice(),
        SYNC_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert!(!report_r2.synchronized);
    assert_eq!(report_r2.r1_records, 1);
    assert_eq!(report_r2.r2_records, 3);
    assert_eq!(report_r2.matched_pairs, 1);
    assert_eq!(report_r2.mismatch_count, 2);
    assert_eq!(
        report_r2.first_mismatch,
        Some(PairMismatch {
            kind: MismatchKind::R2ExtraRecords,
            record: 1,
            r1_id: None,
            r2_id: Some("SRR001.2/2".to_string()),
        })
    );

    let rej_r2 = check_fastq_pairs(
        truncated_r1.as_slice(),
        SYNC_R2,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    match rej_r2 {
        Error::PairMismatch(m) => {
            assert_eq!(m.kind, MismatchKind::R2ExtraRecords);
            assert_eq!(m.record, 1);
            assert_eq!(m.r1_id, None);
            assert_eq!(m.r2_id.as_deref(), Some("SRR001.2/2"));
        }
        other => panic!("expected R2ExtraRecords, got {other:?}"),
    }
}

#[test]
fn reject_policy_fails_fast_without_reading_trailing_malformed_records() {
    let r1 = b"@a/1\nACGT\n+\nIIII\nNOT_A_VALID_FASTQ_RECORD\n";
    let r2 = b"@b/2\nACGT\n+\nIIII\n";
    let err = check_fastq_pairs(
        r1.as_slice(),
        r2.as_slice(),
        &Config::new(IdMatching::Illumina, MismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::PairMismatch(PairMismatch {
            kind: MismatchKind::IdMismatch,
            record: 0,
            ..
        })
    ));
}

#[test]
fn empty_inputs_are_synchronized_in_both_policies() {
    for policy in [MismatchPolicy::Report, MismatchPolicy::Reject] {
        let report = check_fastq_pairs(
            b"".as_slice(),
            b"".as_slice(),
            &Config::new(IdMatching::Illumina, policy),
            &Limits::default(),
        )
        .unwrap();
        assert!(report.synchronized);
        assert_eq!(report.r1_records, 0);
        assert_eq!(report.r2_records, 0);
        assert_eq!(report.r1_bases, 0);
        assert_eq!(report.r2_bases, 0);
        assert_eq!(report.matched_pairs, 0);
        assert_eq!(report.mismatch_count, 0);
        assert_eq!(report.first_mismatch, None);
    }
}

#[test]
fn one_byte_bufreader_and_crlf_produce_identical_reports() {
    let crlf_r1 = SYNC_R1
        .iter()
        .flat_map(|&b| {
            if b == b'\n' {
                vec![b'\r', b'\n']
            } else {
                vec![b]
            }
        })
        .collect::<Vec<u8>>();
    let crlf_r2 = SYNC_R2
        .iter()
        .flat_map(|&b| {
            if b == b'\n' {
                vec![b'\r', b'\n']
            } else {
                vec![b]
            }
        })
        .collect::<Vec<u8>>();

    let r1_tiny = BufReader::with_capacity(1, crlf_r1.as_slice());
    let r2_tiny = BufReader::with_capacity(1, crlf_r2.as_slice());
    let report = check_fastq_pairs(
        r1_tiny,
        r2_tiny,
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&report.to_canonical_json()).unwrap(),
        EXPECTED_SYNC.trim()
    );
}

#[test]
fn rejects_malformed_compressed_empty_id_and_non_utf8_inputs() {
    // Malformed FASTQ (length mismatch)
    let err =
        check_fastq_pairs(INVALID_R1, SYNC_R2, &Config::default(), &Limits::default()).unwrap_err();
    match err {
        Error::SeqIo { port, source } => {
            assert_eq!(port, Port::R1);
            assert!(matches!(
                source.kind(),
                SeqIoErrorKind::LengthMismatch {
                    sequence: 5,
                    quality: 3
                }
            ));
        }
        other => panic!("expected SeqIo LengthMismatch, got {other:?}"),
    }

    // Compressed gzip signature on R2
    let gz = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
    let err = check_fastq_pairs(
        SYNC_R1,
        gz.as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    match err {
        Error::SeqIo { port, source } => {
            assert_eq!(port, Port::R2);
            assert_eq!(source.kind(), SeqIoErrorKind::CompressedInput);
        }
        other => panic!("expected CompressedInput, got {other:?}"),
    }

    // Empty read ID (`@ desc`)
    let empty_id = b"@ description_only\nACGT\n+\nIIII\n";
    let err = check_fastq_pairs(
        empty_id.as_slice(),
        SYNC_R2,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidReadId {
            port: Port::R1,
            record: 0,
            ..
        }
    ));

    // Non-UTF-8 read ID
    let bad_utf8: &[u8] = b"@read_\xff/1\nACGT\n+\nIIII\n";
    let err =
        check_fastq_pairs(bad_utf8, SYNC_R2, &Config::default(), &Limits::default()).unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidReadId {
            port: Port::R1,
            record: 0,
            ..
        }
    ));
}

#[test]
fn enforces_record_size_and_record_count_limits() {
    let tiny_bytes = Limits::new(10, Limits::DEFAULT_MAX_RECORDS);
    let err = check_fastq_pairs(SYNC_R1, SYNC_R2, &Config::default(), &tiny_bytes).unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::SeqIo {
            port: Port::R1,
            source
        } if matches!(source.kind(), SeqIoErrorKind::RecordTooLarge { .. })
    ));

    let tiny_count = Limits::new(Limits::DEFAULT_MAX_RECORD_BYTES, 2);
    let err = check_fastq_pairs(SYNC_R1, SYNC_R2, &Config::default(), &tiny_count).unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::TooManyRecords {
            port: Port::R1,
            limit: 2
        }
    ));
}

#[test]
fn strict_config_parser_accepts_valid_and_rejects_malformed_configs() {
    assert_eq!(
        parse_config(br#"{"idMatching":"illumina","mismatchPolicy":"report"}"#).unwrap(),
        Config::new(IdMatching::Illumina, MismatchPolicy::Report)
    );
    assert_eq!(
        parse_config(br#" { "mismatchPolicy" : "reject" , "idMatching" : "exact" } "#).unwrap(),
        Config::new(IdMatching::Exact, MismatchPolicy::Reject)
    );

    for bad in [
        &b""[..],
        b"{}",
        br#"{"idMatching":"illumina"}"#,
        br#"{"mismatchPolicy":"report"}"#,
        br#"{"idMatching":"illumina","mismatchPolicy":"report","extra":"x"}"#,
        br#"{"idMatching":"illumina","idMatching":"illumina","mismatchPolicy":"report"}"#,
        br#"{"idMatching":"sra","mismatchPolicy":"report"}"#,
        br#"{"idMatching":"illumina","mismatchPolicy":"warn"}"#,
        br#"{"idMatching":1,"mismatchPolicy":"report"}"#,
        br#"{"idMatching":"illumina","mismatchPolicy":"report"} trailing"#,
        b"\xff\xfe",
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {:?}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn json_escapes_special_characters_in_mismatched_read_ids() {
    let r1 = b"@read\"one\\a/1\nACGT\n+\nIIII\n";
    let r2 = b"@read\"two\\b/2\nTGCA\n+\nIIII\n";
    let report = check_fastq_pairs(
        r1.as_slice(),
        r2.as_slice(),
        &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
        &Limits::default(),
    )
    .unwrap();
    let json_bytes = report.to_canonical_json();
    let json = std::str::from_utf8(&json_bytes).unwrap();
    assert!(json.contains(r#""r1Id":"read\"one\\a/1""#));
    assert!(json.contains(r#""r2Id":"read\"two\\b/2""#));
}

#[test]
fn randomized_40_trial_conservation_law_property_tests() {
    // Deterministic xorshift64* PRNG (0 external dependencies).
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };

    for trial in 0..40u64 {
        let n1 = (next_u64() % 18) as usize;
        let n2 = (next_u64() % 18) as usize;
        let mode = if trial % 2 == 0 {
            IdMatching::Illumina
        } else {
            IdMatching::Exact
        };

        let mut r1_bytes = Vec::new();
        let mut r2_bytes = Vec::new();
        let mut expected_r1_bases: u64 = 0;
        let mut expected_r2_bases: u64 = 0;

        for i in 0..n1.max(n2) {
            let roll = next_u64() % 10;
            let base_id = format!("t{trial}_r{i}");
            let (id1, id2) = match roll {
                0..=4 => (format!("{base_id}/1"), format!("{base_id}/2")),
                5..=6 => (
                    format!("{base_id} 1:N:0:ATCG"),
                    format!("{base_id} 2:N:0:ATCG"),
                ),
                7 => (format!("{base_id}/2"), format!("{base_id}/1")), // swapped
                8 => (format!("{base_id}_a/1"), format!("{base_id}_b/2")), // ID mismatch
                _ => (base_id.clone(), base_id.clone()),
            };

            if i < n1 {
                let len = (next_u64() % 12) as usize;
                let seq = "ACGT".repeat(3);
                let qual = "IIII".repeat(3);
                r1_bytes.extend_from_slice(
                    format!("@{id1}\n{}\n+\n{}\n", &seq[..len], &qual[..len]).as_bytes(),
                );
                expected_r1_bases += len as u64;
            }
            if i < n2 {
                let len = (next_u64() % 12) as usize;
                let seq = "TGCA".repeat(3);
                let qual = "HHHH".repeat(3);
                r2_bytes.extend_from_slice(
                    format!("@{id2}\n{}\n+\n{}\n", &seq[..len], &qual[..len]).as_bytes(),
                );
                expected_r2_bases += len as u64;
            }
        }

        let report = check_fastq_pairs(
            r1_bytes.as_slice(),
            r2_bytes.as_slice(),
            &Config::new(mode, MismatchPolicy::Report),
            &Limits::default(),
        )
        .unwrap();

        assert_eq!(report.r1_records, n1 as u64);
        assert_eq!(report.r2_records, n2 as u64);
        assert_eq!(report.r1_bases, expected_r1_bases);
        assert_eq!(report.r2_bases, expected_r2_bases);
        // Exact conservation laws!
        assert_eq!(
            report.matched_pairs + report.mismatch_count,
            report.r1_records.max(report.r2_records)
        );
        assert_eq!(report.synchronized, report.mismatch_count == 0);
        assert_eq!(report.first_mismatch.is_none(), report.synchronized);

        // Reject policy agrees on synchronized vs firstMismatch!
        let rej = check_fastq_pairs(
            r1_bytes.as_slice(),
            r2_bytes.as_slice(),
            &Config::new(mode, MismatchPolicy::Reject),
            &Limits::default(),
        );
        if report.synchronized {
            let ok = rej.unwrap();
            assert!(ok.synchronized);
            assert_eq!(ok.matched_pairs, report.matched_pairs);
        } else {
            match rej.unwrap_err() {
                Error::PairMismatch(m) => {
                    assert_eq!(Some(m), report.first_mismatch);
                }
                other => panic!("expected PairMismatch on trial {trial}, got {other:?}"),
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn standalone_cli_exits_zero_on_report_and_two_on_reject() {
    use std::path::Path;
    use std::process::Command;

    let bin = env!("CARGO_BIN_EXE_moonwater-fastq-pair-check");
    let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");

    let ok = Command::new(bin)
        .args([
            "-1",
            fx.join("sync-r1.fq").to_str().unwrap(),
            "-2",
            fx.join("sync-r2.fq").to_str().unwrap(),
            "--id-matching",
            "illumina",
            "--mismatch-policy",
            "report",
        ])
        .output()
        .unwrap();
    assert!(ok.status.success());
    assert_eq!(
        std::str::from_utf8(&ok.stdout).unwrap().trim(),
        EXPECTED_SYNC.trim()
    );

    let rej = Command::new(bin)
        .args([
            "--r1",
            fx.join("mismatch-r1.fq").to_str().unwrap(),
            "--r2",
            fx.join("mismatch-r2.fq").to_str().unwrap(),
            "--mismatch-policy",
            "reject",
        ])
        .output()
        .unwrap();
    assert_eq!(rej.status.code(), Some(2));
    assert!(rej.stdout.is_empty());

    let human = Command::new(bin)
        .args([
            "-1",
            fx.join("sync-r1.fq").to_str().unwrap(),
            "-2",
            fx.join("sync-r2.fq").to_str().unwrap(),
            "--human",
        ])
        .output()
        .unwrap();
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).contains("synchronized:   true"));
}
