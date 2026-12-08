//! Conformance, invariant, randomized oracle, and edge-case tests for `moonwater.bed-merge` v0.1.0.

use std::io::BufReader;

use moonwater_bed_merge::{merge_intervals, parse_config, Config, Error, Limits, MAX_DISTANCE};
use moonwater_bedio::ErrorKind as BedIoErrorKind;

fn run_merge(input: &[u8], distance: u64) -> Vec<u8> {
    let cfg = Config::new(distance);
    let mut out = Vec::new();
    let r1 = merge_intervals(input, &mut out, &cfg, &Limits::default()).unwrap();
    let mut out_chunked = Vec::new();
    let r2 = merge_intervals(
        BufReader::with_capacity(1, input),
        &mut out_chunked,
        &cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out, out_chunked, "1-byte BufReader diverged from slice");
    assert_eq!(r1, r2);
    out
}

#[test]
fn hand_derived_unsorted_overlaps_bookended_and_distance() {
    let input = b"# Unsorted BED3+ sample with overlaps, book-ended intervals, and gaps\n\
                  track name=\"demo_intervals\" description=\"Moonwater bed-merge fixture\"\n\
                  chr2\t50\t80\tpeak_b\n\
                  chr1\t30\t40\tpeak_a3\n\
                  chr1\t10\t20\tpeak_a1\t100\t+\n\
                  chr1\t20\t25\tpeak_a2\n\
                  chr1\t15\t18\tnested\n\
                  chr10\t5\t15\n\
                  chr2\t85\t100\n";

    let merged_d0 = run_merge(input, 0);
    assert_eq!(
        std::str::from_utf8(&merged_d0).unwrap(),
        "chr1\t10\t25\nchr1\t30\t40\nchr10\t5\t15\nchr2\t50\t80\nchr2\t85\t100\n"
    );

    // Distance 4 keeps gaps of 5 separate.
    assert_eq!(run_merge(input, 4), merged_d0);

    // Distance 5 merges gaps of exactly 5 on both chr1 and chr2.
    let merged_d5 = run_merge(input, 5);
    assert_eq!(
        std::str::from_utf8(&merged_d5).unwrap(),
        "chr1\t10\t40\nchr10\t5\t15\nchr2\t50\t100\n"
    );

    // Idempotence: merging already-merged output produces identical bytes.
    assert_eq!(run_merge(&merged_d0, 0), merged_d0);
    assert_eq!(run_merge(&merged_d5, 5), merged_d5);
}

#[test]
fn empty_and_header_only_inputs_produce_empty_output() {
    for payload in [
        &b""[..],
        &b"\n\r\n"[..],
        &b"# comment\ntrack name=empty\nbrowser position chr1:1-10\n"[..],
    ] {
        let mut out = Vec::new();
        let report =
            merge_intervals(payload, &mut out, &Config::new(0), &Limits::default()).unwrap();
        assert!(out.is_empty());
        assert_eq!(report.records_read, 0);
        assert_eq!(report.merged_records, 0);
        assert_eq!(report.chrom_count, 0);
        assert_eq!(report.merged_bases, 0);
    }
}

#[test]
fn saturating_distance_near_u64_max_never_wraps() {
    let input = format!("chr1\t{}\t{}\nchr1\t0\t10\n", u64::MAX - 5, u64::MAX);
    let out = run_merge(input.as_bytes(), 100);
    let expected = format!("chr1\t0\t10\nchr1\t{}\t{}\n", u64::MAX - 5, u64::MAX);
    assert_eq!(String::from_utf8(out).unwrap(), expected);
}

#[test]
fn rejects_malformed_bed_compressed_input_and_limits() {
    let mut out = Vec::new();
    let err = merge_intervals(
        &b"chr1\t10\t20\nchr1\t50\t30\n"[..],
        &mut out,
        &Config::new(0),
        &Limits::default(),
    )
    .unwrap_err();
    match err {
        Error::BedIo(bed_err) => {
            assert_eq!(
                bed_err.kind(),
                BedIoErrorKind::EmptyOrInvertedInterval { start: 50, end: 30 }
            );
            assert_eq!(bed_err.line(), Some(2));
            assert_eq!(bed_err.record_index(), Some(1));
        }
        other => panic!("unexpected error: {other}"),
    }

    let err = merge_intervals(
        &b"\x1f\x8b\x08\x00"[..],
        &mut out,
        &Config::new(0),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::BedIo(ref e) if e.kind() == BedIoErrorKind::CompressedInput
    ));

    // Limit enforcement: max_records
    let err = merge_intervals(
        &b"chr1\t0\t10\nchr1\t20\t30\nchr1\t40\t50\n"[..],
        &mut out,
        &Config::new(0),
        &Limits::new(1024, 2),
    )
    .unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::BedIo(ref e) if e.kind() == BedIoErrorKind::TooManyRecords { limit: 2 }
    ));

    // Limit enforcement: max_line_bytes
    let err = merge_intervals(
        &b"chr1\t0\t1000000000\n"[..],
        &mut out,
        &Config::new(0),
        &Limits::new(8, 100),
    )
    .unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::BedIo(ref e) if e.kind() == BedIoErrorKind::LineTooLong { limit: 8 }
    ));
}

#[test]
fn config_parser_enforces_exact_schema() {
    assert_eq!(parse_config(br#"{"distance":0}"#).unwrap(), Config::new(0));
    assert_eq!(
        parse_config(b" { \"distance\" : 1000000000 } \n").unwrap(),
        Config::new(MAX_DISTANCE)
    );

    for bad in [
        &b"{}"[..],
        &b"{\"distance\":-1}"[..],
        &b"{\"distance\":1000000001}"[..],
        &b"{\"distance\":1.5}"[..],
        &b"{\"distance\":\"0\"}"[..],
        &b"{\"distance\":01}"[..],
        &b"{\"distance\":0,\"extra\":1}"[..],
        &b"{\"distance\":0,\"distance\":0}"[..],
        &b"{\"distance\":0} trailing"[..],
        &b"[]"[..],
        &[0xff, 0xfe],
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {:?}",
            String::from_utf8_lossy(bad)
        );
    }
}

/// Deterministic xorshift64 PRNG for zero-dependency property tests.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

/// Independent quadratic fixed-point merge oracle over `(chrom, start, end)` tuples.
fn naive_merge_oracle(mut items: Vec<(&'static str, u64, u64)>, distance: u64) -> String {
    loop {
        let mut merged_any = false;
        'outer: for i in 0..items.len() {
            for j in (i + 1)..items.len() {
                if items[i].0 == items[j].0 {
                    let (a_s, a_e) = (items[i].1, items[i].2);
                    let (b_s, b_e) = (items[j].1, items[j].2);
                    if a_s <= b_e.saturating_add(distance) && b_s <= a_e.saturating_add(distance) {
                        items[i].1 = a_s.min(b_s);
                        items[i].2 = a_e.max(b_e);
                        items.swap_remove(j);
                        merged_any = true;
                        break 'outer;
                    }
                }
            }
        }
        if !merged_any {
            break;
        }
    }
    items.sort();
    let mut out = String::new();
    for (c, s, e) in items {
        out.push_str(&format!("{c}\t{s}\t{e}\n"));
    }
    out
}

#[test]
fn randomized_property_oracle_and_permutation_invariance() {
    let chroms = ["chr1", "chr2", "chr10", "chrX", "scaffold_1"];
    let mut rng = Rng(0x5eed_cafe_1234_5678);

    for _trial in 0..60 {
        let n = (rng.next_u64() % 35) as usize;
        let distance = rng.next_u64() % 6;
        let mut items = Vec::with_capacity(n);
        for _ in 0..n {
            let c = chroms[(rng.next_u64() as usize) % chroms.len()];
            let s = rng.next_u64() % 60;
            let len = 1 + (rng.next_u64() % 12);
            items.push((c, s, s + len));
        }

        let mut bed = String::new();
        for &(c, s, e) in &items {
            bed.push_str(&format!("{c}\t{s}\t{e}\n"));
        }

        let expected = naive_merge_oracle(items.clone(), distance);
        let observed = String::from_utf8(run_merge(bed.as_bytes(), distance)).unwrap();
        assert_eq!(observed, expected);

        // Reverse order permutation invariance.
        items.reverse();
        let mut bed_rev = String::new();
        for &(c, s, e) in &items {
            bed_rev.push_str(&format!("{c}\t{s}\t{e}\n"));
        }
        let observed_rev = String::from_utf8(run_merge(bed_rev.as_bytes(), distance)).unwrap();
        assert_eq!(observed_rev, expected);

        // Idempotence.
        let idemp = String::from_utf8(run_merge(observed.as_bytes(), distance)).unwrap();
        assert_eq!(idemp, expected);
    }
}
