//! Conformance, exact-decimal arithmetic, interval-tree, and fail-closed guardrail
//! tests for `moonwater.bed-map` v0.1.0.

use std::io::BufReader;

use moonwater_bed_map::{
    map_intervals, parse_config, ChromMismatchPolicy, Config, Error, ExactDecimal, Limits,
    Operation,
};
use moonwater_bedio::ErrorKind as BedIoErrorKind;

fn run_map(targets: &[u8], values: &[u8], config: &Config) -> Vec<u8> {
    let mut out = Vec::new();
    let r1 = map_intervals(targets, values, &mut out, config, &Limits::default()).unwrap();
    let mut out_chunked = Vec::new();
    let r2 = map_intervals(
        BufReader::with_capacity(1, targets),
        BufReader::with_capacity(1, values),
        &mut out_chunked,
        config,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out, out_chunked, "1-byte BufReader diverged from slice");
    assert_eq!(r1, r2);
    out
}

#[test]
fn all_seven_operations_preserve_target_order_columns_and_exact_semantics() {
    let targets = b"# probe windows\n\
                    track name=probes\n\
                    chr2\t100\t150\tcg000001\t100\t+\n\
                    chr1\t10\t60\tcg000002\t200\t-\n\
                    chr1\t100\t150\tcg000003\t300\t+\n\
                    chr1\t200\t250\tcg000004\t400\t+\n\
                    chrM\t0\t50\tcg000005\t500\t+\n";
    let values = b"# methylation sites\n\
                   chr1\t15\t16\t0.25\t10\n\
                   chr1\t25\t26\t0.75\t20\n\
                   chr1\t25\t26\t0.50\t30\n\
                   chr1\t60\t61\t0.99\t40\n\
                   chr1\t210\t211\t1.00\t12\n\
                   chr1\t220\t221\t0.00\t8\n\
                   chr1\t230\t231\t0.00\t4\n\
                   chr2\t110\t111\t0.40\t15\n\
                   chr2\t120\t121\t0.60\t25\n\
                   chrM\t10\t11\t0.10\t5\n\
                   chrM\t20\t21\t0.30\t15\n\
                   chrM\t30\t31\t0.20\t10\n";

    // mean (default)
    let out_mean = run_map(targets, values, &Config::default());
    assert_eq!(
        std::str::from_utf8(&out_mean).unwrap(),
        "chr2\t100\t150\tcg000001\t100\t+\t0.500000\n\
         chr1\t10\t60\tcg000002\t200\t-\t0.500000\n\
         chr1\t100\t150\tcg000003\t300\t+\t.\n\
         chr1\t200\t250\tcg000004\t400\t+\t0.333333\n\
         chrM\t0\t50\tcg000005\t500\t+\t0.200000\n"
    );

    // count
    let out_count = run_map(
        targets,
        values,
        &Config {
            operation: Operation::Count,
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_count).unwrap(),
        "chr2\t100\t150\tcg000001\t100\t+\t2\n\
         chr1\t10\t60\tcg000002\t200\t-\t3\n\
         chr1\t100\t150\tcg000003\t300\t+\t0\n\
         chr1\t200\t250\tcg000004\t400\t+\t3\n\
         chrM\t0\t50\tcg000005\t500\t+\t3\n"
    );

    // sum (column 5)
    let out_sum = run_map(
        targets,
        values,
        &Config {
            operation: Operation::Sum,
            value_column: 5,
            empty_value: "NA".to_string(),
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_sum).unwrap(),
        "chr2\t100\t150\tcg000001\t100\t+\t40.000000\n\
         chr1\t10\t60\tcg000002\t200\t-\t60.000000\n\
         chr1\t100\t150\tcg000003\t300\t+\tNA\n\
         chr1\t200\t250\tcg000004\t400\t+\t24.000000\n\
         chrM\t0\t50\tcg000005\t500\t+\t30.000000\n"
    );

    // median (even count on chr2 -> (0.40+0.60)/2 = 0.500000; odd on chr1 -> 0.500000, 0.000000)
    let out_median = run_map(
        targets,
        values,
        &Config {
            operation: Operation::Median,
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_median).unwrap(),
        "chr2\t100\t150\tcg000001\t100\t+\t0.500000\n\
         chr1\t10\t60\tcg000002\t200\t-\t0.500000\n\
         chr1\t100\t150\tcg000003\t300\t+\t.\n\
         chr1\t200\t250\tcg000004\t400\t+\t0.000000\n\
         chrM\t0\t50\tcg000005\t500\t+\t0.200000\n"
    );

    // min and max
    let out_min = run_map(
        targets,
        values,
        &Config {
            operation: Operation::Min,
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_min).unwrap(),
        "chr2\t100\t150\tcg000001\t100\t+\t0.400000\n\
         chr1\t10\t60\tcg000002\t200\t-\t0.250000\n\
         chr1\t100\t150\tcg000003\t300\t+\t.\n\
         chr1\t200\t250\tcg000004\t400\t+\t0.000000\n\
         chrM\t0\t50\tcg000005\t500\t+\t0.100000\n"
    );
    let out_max = run_map(
        targets,
        values,
        &Config {
            operation: Operation::Max,
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_max).unwrap(),
        "chr2\t100\t150\tcg000001\t100\t+\t0.600000\n\
         chr1\t10\t60\tcg000002\t200\t-\t0.750000\n\
         chr1\t100\t150\tcg000003\t300\t+\t.\n\
         chr1\t200\t250\tcg000004\t400\t+\t1.000000\n\
         chrM\t0\t50\tcg000005\t500\t+\t0.300000\n"
    );

    // threshold_call with dropEmpty=true
    let out_thresh = run_map(
        targets,
        values,
        &Config {
            operation: Operation::ThresholdCall,
            drop_empty: true,
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_thresh).unwrap(),
        "chr2\t100\t150\tcg000001\t100\t+\t1\n\
         chr1\t10\t60\tcg000002\t200\t-\t1\n\
         chr1\t200\t250\tcg000004\t400\t+\t0\n\
         chrM\t0\t50\tcg000005\t500\t+\t0\n"
    );
}

#[test]
fn exact_round_half_to_even_negative_values_scientific_notation_and_threshold_ties() {
    // Tests that would drift under IEEE 754 binary floats (0.1 + 0.2 == 0.3, exact ties).
    let targets = b"chr1\t0\t10\ttie_even_down\n\
                    chr1\t10\t20\ttie_odd_up\n\
                    chr1\t20\t30\tneg_zero_tie\n\
                    chr1\t30\t40\tneg_odd_tie\n\
                    chr1\t40\t50\tfloat_trap\n";
    let values = b"chr1\t1\t2\t0.0000005\n\
                   chr1\t11\t12\t0.0000015\n\
                   chr1\t21\t22\t-5e-7\n\
                   chr1\t31\t32\t-1.5e-6\n\
                   chr1\t41\t42\t0.1\n\
                   chr1\t42\t43\t0.2\n";

    let out_sum = run_map(
        targets,
        values,
        &Config {
            operation: Operation::Sum,
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_sum).unwrap(),
        "chr1\t0\t10\ttie_even_down\t0.000000\n\
         chr1\t10\t20\ttie_odd_up\t0.000002\n\
         chr1\t20\t30\tneg_zero_tie\t0.000000\n\
         chr1\t30\t40\tneg_odd_tie\t-0.000002\n\
         chr1\t40\t50\tfloat_trap\t0.300000\n"
    );

    // Exact rational threshold_call on 0.1 + 0.2 => mean = 0.15 >= 0.15 -> 1; negative threshold!
    let out_call = run_map(
        targets,
        values,
        &Config {
            operation: Operation::ThresholdCall,
            call_threshold: "0.15".to_string(),
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_call).unwrap(),
        "chr1\t0\t10\ttie_even_down\t0\n\
         chr1\t10\t20\ttie_odd_up\t0\n\
         chr1\t20\t30\tneg_zero_tie\t0\n\
         chr1\t30\t40\tneg_odd_tie\t0\n\
         chr1\t40\t50\tfloat_trap\t1\n"
    );

    // Negative threshold comparison: -0.0000005 >= -0.000001 -> 1, -0.0000015 < -0.000001 -> 0
    let out_neg_call = run_map(
        targets,
        values,
        &Config {
            operation: Operation::ThresholdCall,
            call_threshold: "-0.000001".to_string(),
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out_neg_call).unwrap(),
        "chr1\t0\t10\ttie_even_down\t1\n\
         chr1\t10\t20\ttie_odd_up\t1\n\
         chr1\t20\t30\tneg_zero_tie\t1\n\
         chr1\t30\t40\tneg_odd_tie\t0\n\
         chr1\t40\t50\tfloat_trap\t1\n"
    );
}

#[test]
fn interval_tree_handles_nested_spanning_intervals_accurately() {
    // One spanning interval [0, 100000) plus 200 tiny intervals [i*10, i*10+5).
    let mut values = Vec::new();
    values.extend_from_slice(b"chr1\t0\t100000\t100\n");
    for i in 0..200u64 {
        let line = format!("chr1\t{}\t{}\t1\n", i * 10, i * 10 + 5);
        values.extend_from_slice(line.as_bytes());
    }
    let targets = b"chr1\t500\t505\tp_hit\nchr1\t506\t509\tp_span_only\n";
    let out = run_map(
        targets,
        &values,
        &Config {
            operation: Operation::Sum,
            ..Config::default()
        },
    );
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        "chr1\t500\t505\tp_hit\t101.000000\n\
         chr1\t506\t509\tp_span_only\t100.000000\n"
    );
}

#[test]
fn count_accepts_bed3_values_and_empty_streams_validate_both_ports() {
    // Count mode does not require valueColumn on values rows.
    let targets = b"chr1\t0\t10\tp1\nchr1\t20\t30\tp2\n";
    let bed3_values = b"chr1\t2\t5\nchr1\t6\t9\n";
    let out = run_map(
        targets,
        bed3_values,
        &Config {
            operation: Operation::Count,
            drop_empty: true,
            ..Config::default()
        },
    );
    assert_eq!(out, b"chr1\t0\t10\tp1\t2\n");

    // Empty targets still validates values.
    let mut out_buf = Vec::new();
    let err = map_intervals(
        b"# empty targets\n".as_slice(),
        b"chr1\t0\t10\tBAD_SECRET_VALUE\n".as_slice(),
        &mut out_buf,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_buf.is_empty());
    assert!(matches!(
        err,
        Error::InvalidNumericValue {
            value_column: 4,
            line: 1,
            record: 0
        }
    ));
    // PHI-safe: raw value token must never appear in error message.
    assert!(!err.to_string().contains("BAD_SECRET_VALUE"));

    // Empty values emits placeholder / 0 or empty with dropEmpty=true.
    let out_empty_vals = run_map(targets, b"", &Config::default());
    assert_eq!(out_empty_vals, b"chr1\t0\t10\tp1\t.\nchr1\t20\t30\tp2\t.\n");
}

#[test]
fn rejects_chrom_mismatch_missing_column_compressed_limits_and_bad_configs() {
    let mut out = Vec::new();

    // 1. Chrom naming mismatch fails closed with 0 stdout bytes (even with dropEmpty=true)
    let err = map_intervals(
        b"1\t10\t20\tp1\nMT\t0\t5\tp2\n".as_slice(),
        b"chr1\t12\t15\t0.5\nchrM\t1\t2\t0.8\n".as_slice(),
        &mut out,
        &Config {
            drop_empty: true,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    match err {
        Error::ChromNamingMismatch {
            targets_chrom,
            values_chrom,
        } => {
            assert_eq!(targets_chrom, "1");
            assert_eq!(values_chrom, "chr1");
        }
        other => panic!("expected ChromNamingMismatch, got {other:?}"),
    }

    // Under ignore policy, succeeds cleanly with uncovered targets.
    let ignored = run_map(
        b"1\t10\t20\tp1\n",
        b"chr1\t12\t15\t0.5\n",
        &Config {
            chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
            ..Config::default()
        },
    );
    assert_eq!(ignored, b"1\t10\t20\tp1\t.\n");

    // Non-overlapping distinct chromosomes with no naming match (chr2 vs chr1) succeed cleanly!
    let disjoint_chroms = run_map(
        b"chr2\t10\t20\tp1\n",
        b"chr1\t12\t15\t0.5\n",
        &Config::default(),
    );
    assert_eq!(disjoint_chroms, b"chr2\t10\t20\tp1\t.\n");

    // 2. Missing valueColumn
    let err = map_intervals(
        b"chr1\t0\t10\n".as_slice(),
        b"chr1\t2\t5\t0.5\n".as_slice(),
        &mut out,
        &Config {
            value_column: 5,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidValueColumn {
            value_column: 5,
            found: 4,
            line: 1,
            record: 0
        }
    ));

    // 3. Compressed input rejected
    let err = map_intervals(
        &[0x1f, 0x8b, 0x08, 0x00][..],
        b"chr1\t0\t10\t1\n".as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::BedIo { port: "targets", ref source } if source.kind() == BedIoErrorKind::CompressedInput
    ));

    // 4. Limits exceeded
    let err = map_intervals(
        b"chr1\t0\t10\n".as_slice(),
        b"chr1\t1\t2\t1\nchr1\t3\t4\t2\n".as_slice(),
        &mut out,
        &Config::default(),
        &Limits::new(1024, 1),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // 5. Strict config JSON validation
    assert_eq!(parse_config(b"{}").unwrap(), Config::default());
    assert!(parse_config(br#"{"valueColumn":3}"#).is_err());
    assert!(parse_config(br#"{"operation":"mode"}"#).is_err());
    assert!(parse_config(br#"{"callThreshold":0.5}"#).is_err());
    assert!(parse_config(br#"{"callThreshold":"NaN"}"#).is_err());
    assert!(parse_config(br#"{"emptyValue":""}"#).is_err());
    assert!(parse_config(br#"{"emptyValue":"a\tb"}"#).is_err());
    assert!(parse_config(br#"{"emptyValue":"a\nb"}"#).is_err());
    assert!(parse_config(br#"{"dropEmpty":"true"}"#).is_err());
    assert!(parse_config(br#"{"unknown":1}"#).is_err());
    assert!(parse_config(br#"{"operation":"mean","operation":"sum"}"#).is_err());
    assert!(parse_config(b"{} trailing").is_err());

    // 6. ExactDecimal ordering sanity
    assert!(ExactDecimal::parse_str("-1.5").unwrap() < ExactDecimal::parse_str("-0.25").unwrap());
    assert!(
        ExactDecimal::parse_str("0.1").unwrap() < ExactDecimal::parse_str("0.1000001").unwrap()
    );
    assert_eq!(
        ExactDecimal::parse_str("0.5000").unwrap(),
        ExactDecimal::parse_str("5e-1").unwrap()
    );
    assert!(ExactDecimal::parse_str("NaN").is_none());
    assert!(ExactDecimal::parse_str("inf").is_none());
    assert!(ExactDecimal::parse_str(".").is_none());
}
