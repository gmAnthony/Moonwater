//! Deep edge-case, golden-fixture, streaming, and error-contract coverage
//! for `moonwater-bed-subtract` (portable across native and `wasm32-wasip1`).

#![forbid(unsafe_code)]

use moonwater_bed_subtract::{
    parse_config, subtract_intervals_bytes, BedSubtractStream, Config, Limits, MinOverlapFraction,
};

const TARGETS_A: &[u8] = include_bytes!("../fixtures/targets-a.bed");
const MASK_B: &[u8] = include_bytes!("../fixtures/mask-b.bed");
const EXPECTED_TRIM: &[u8] = include_bytes!("../fixtures/expected-trim.bed");
const EXPECTED_REMOVE_F50: &[u8] = include_bytes!("../fixtures/expected-remove-entire-f50.bed");

#[test]
fn golden_fixtures_match_trim_and_remove_entire_f50() {
    let out_trim =
        subtract_intervals_bytes(MASK_B, TARGETS_A, &Config::default(), &Limits::default())
            .unwrap();
    assert_eq!(out_trim, EXPECTED_TRIM);

    let cfg_rem = parse_config(br#"{"mode":"remove_entire","minOverlapFraction":"0.5"}"#).unwrap();
    let out_rem =
        subtract_intervals_bytes(MASK_B, TARGETS_A, &cfg_rem, &Limits::default()).unwrap();
    assert_eq!(out_rem, EXPECTED_REMOVE_F50);
}

#[test]
fn empty_a_or_empty_b_and_unsorted_overlapping_b() {
    assert_eq!(
        subtract_intervals_bytes(MASK_B, b"", &Config::default(), &Limits::default()).unwrap(),
        b""
    );
    assert_eq!(
        subtract_intervals_bytes(b"", TARGETS_A, &Config::default(), &Limits::default()).unwrap(),
        TARGETS_A
    );

    // Unsorted, duplicate, book-ended, and nested intervals in B
    let messy_b = b"chr1\t40\t60\nchr1\t20\t30\nchr1\t25\t40\nchr1\t20\t30\n";
    let a = b"chr1\t10\t70\tprobe\n";
    let out = subtract_intervals_bytes(messy_b, a, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, b"chr1\t10\t20\tprobe\nchr1\t60\t70\tprobe\n");
}

#[test]
fn bookended_b_does_not_overlap_a() {
    let a = b"chr1\t10\t20\tA\n";
    let b = b"chr1\t0\t10\nchr1\t20\t30\n";
    let out = subtract_intervals_bytes(b, a, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, a);
}

#[test]
fn min_overlap_fraction_boundary_precision() {
    // Exact check: 1 * 10^18 = 10^18 >= 3 * 333333333333333333 = 999999999999999999
    assert!(MinOverlapFraction::parse("0.333333333333333333")
        .unwrap()
        .satisfies(1, 3));
    assert!(!MinOverlapFraction::parse("0.333333333333333334")
        .unwrap()
        .satisfies(1, 3));
    assert!(MinOverlapFraction::parse("1").unwrap().satisfies(10, 10));
    assert!(!MinOverlapFraction::parse("1").unwrap().satisfies(9, 10));
}

#[test]
fn drop_extra_columns_emits_strict_bed3() {
    let cfg = parse_config(br#"{"preserveExtraColumns":false}"#).unwrap();
    let out = subtract_intervals_bytes(MASK_B, TARGETS_A, &cfg, &Limits::default()).unwrap();
    assert_eq!(
        out,
        b"chr1\t100\t200\nchr1\t300\t400\nchr1\t650\t800\nchr2\t50\t100\nchr2\t150\t250\n"
    );
}

#[test]
fn enforces_limits_and_malformed_bed_errors() {
    let tiny_line = Limits::new(10, 100);
    let err =
        subtract_intervals_bytes(MASK_B, TARGETS_A, &Config::default(), &tiny_line).unwrap_err();
    assert_eq!(err.kind_name(), "line_too_long");
    assert_eq!(err.exit_code(), 4);

    let tiny_recs = Limits::new(4096, 2);
    let err2 =
        subtract_intervals_bytes(MASK_B, TARGETS_A, &Config::default(), &tiny_recs).unwrap_err();
    assert_eq!(err2.kind_name(), "too_many_records");
    assert_eq!(err2.exit_code(), 4);

    let inv = subtract_intervals_bytes(
        b"chr1\t50\t10\n",
        TARGETS_A,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(inv.kind_name(), "empty_or_inverted_interval");
    assert_eq!(inv.exit_code(), 2);
}

#[test]
fn stream_state_errors_and_1byte_invariance_on_goldens() {
    let mut s = BedSubtractStream::new(Config::default(), Limits::default());
    let mut out = Vec::new();
    // Pushing `a` before `end_b` must fail closed.
    assert_eq!(s.push_a(TARGETS_A, &mut out).unwrap_err().exit_code(), 3);

    // 1-byte streaming matches golden byte-for-byte
    let mut s2 = BedSubtractStream::new(Config::default(), Limits::default());
    for byte in MASK_B.chunks(1) {
        s2.push_b(byte).unwrap();
    }
    s2.end_b().unwrap();
    for byte in TARGETS_A.chunks(1) {
        s2.push_a(byte, &mut out).unwrap();
    }
    s2.end_a(&mut out).unwrap();
    let rep = s2.finish().unwrap();
    assert_eq!(out, EXPECTED_TRIM);
    assert_eq!(rep.records_a, 4);
    assert_eq!(rep.records_b, 4);
    assert_eq!(rep.emitted_records, 5);
    assert_eq!(rep.removed_records, 1);
}
