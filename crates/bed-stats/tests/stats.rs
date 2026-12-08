//! Conformance, invariant, randomized property, and edge-case tests for `moonwater.bed-stats` v0.1.0.

use std::collections::BTreeSet;
use std::io::BufReader;

use moonwater_bed_stats::{compute_bed_stats, parse_config, BedStats, Config, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;

fn summarize(input: &[u8]) -> BedStats {
    let s1 = compute_bed_stats(input, &Config::default(), &Limits::default()).unwrap();
    let s2 = compute_bed_stats(
        BufReader::with_capacity(1, input),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(s1, s2, "1-byte BufReader diverged from slice");
    s1
}

#[test]
fn hand_derived_unsorted_and_even_median_fixtures() {
    let unsorted = b"# Unsorted BED3+ sample for bed-stats\n\
                     track name=\"demo_stats\"\n\
                     chr2\t50\t80\tpeak_b\n\
                     chr1\t30\t40\tpeak_a3\n\
                     chr1\t10\t20\tpeak_a1\t100\t+\n\
                     chr1\t20\t25\tpeak_a2\n\
                     chr1\t15\t18\tnested\n\
                     chr10\t5\t15\n\
                     chr2\t85\t100\n";
    let s = summarize(unsorted);
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        r#"{"chromCount":3,"chromosomes":[{"chrom":"chr1","intervalCount":4,"mergedBases":25,"mergedIntervalCount":2,"totalBases":28},{"chrom":"chr10","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10},{"chrom":"chr2","intervalCount":2,"mergedBases":45,"mergedIntervalCount":2,"totalBases":45}],"intervalCount":7,"maxLength":30,"medianLength":10,"mergedBases":80,"mergedIntervalCount":5,"minLength":3,"totalBases":83}"#
    );

    let even = b"chrA\t0\t5\nchrA\t2\t12\nchrB\t100\t120\nchrB\t200\t240\n";
    let se = summarize(even);
    assert_eq!(
        std::str::from_utf8(&se.to_canonical_json()).unwrap(),
        r#"{"chromCount":2,"chromosomes":[{"chrom":"chrA","intervalCount":2,"mergedBases":12,"mergedIntervalCount":1,"totalBases":15},{"chrom":"chrB","intervalCount":2,"mergedBases":60,"mergedIntervalCount":2,"totalBases":60}],"intervalCount":4,"maxLength":40,"medianLength":10,"mergedBases":72,"mergedIntervalCount":3,"minLength":5,"totalBases":75}"#
    );
    assert!((se.mean_length().unwrap() - 18.75).abs() < 1e-12);
    assert!((se.mean_merged_length().unwrap() - 24.0).abs() < 1e-12);
    assert!((se.redundancy_ratio().unwrap() - (75.0 / 72.0)).abs() < 1e-12);
}

#[test]
fn empty_and_header_only_inputs_emit_explicit_nulls() {
    for payload in [
        &b""[..],
        &b"\n\r\n"[..],
        &b"# comment\ntrack name=empty\n"[..],
    ] {
        let s = summarize(payload);
        assert_eq!(s.chrom_count, 0);
        assert_eq!(s.interval_count, 0);
        assert_eq!(s.total_bases, 0);
        assert_eq!(s.merged_bases, 0);
        assert_eq!(s.merged_interval_count, 0);
        assert_eq!(s.min_length, None);
        assert_eq!(s.median_length, None);
        assert_eq!(s.max_length, None);
        assert_eq!(s.mean_length(), None);
        assert_eq!(s.mean_merged_length(), None);
        assert_eq!(s.redundancy_ratio(), None);
        assert_eq!(
            std::str::from_utf8(&s.to_canonical_json()).unwrap(),
            r#"{"chromCount":0,"chromosomes":[],"intervalCount":0,"maxLength":null,"medianLength":null,"mergedBases":0,"mergedIntervalCount":0,"minLength":null,"totalBases":0}"#
        );
    }
}

#[test]
fn json_escapes_quotes_and_backslashes_in_chrom_names() {
    let input = b"chr\"1\\a\t10\t20\n";
    let s = summarize(input);
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        r#"{"chromCount":1,"chromosomes":[{"chrom":"chr\"1\\a","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10}],"intervalCount":1,"maxLength":10,"medianLength":10,"mergedBases":10,"mergedIntervalCount":1,"minLength":10,"totalBases":10}"#
    );
}

#[test]
fn rejects_malformed_bed_compressed_input_overflow_and_limits() {
    let err = compute_bed_stats(
        &b"chr1\t10\t10\n"[..],
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::BedIo(ref e) if e.kind() == BedIoErrorKind::EmptyOrInvertedInterval { start: 10, end: 10 }
    ));

    let err = compute_bed_stats(
        &b"\x1f\x8b\x08\x00"[..],
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::BedIo(ref e) if e.kind() == BedIoErrorKind::CompressedInput
    ));

    // Checked u64 overflow on totalBases
    let huge = format!("chr1\t0\t{}\nchr2\t0\t10\n", u64::MAX);
    let err =
        compute_bed_stats(huge.as_bytes(), &Config::default(), &Limits::default()).unwrap_err();
    assert!(matches!(err, Error::Overflow));
    assert!(err.is_limit());

    // Limit enforcement: max_records
    let err = compute_bed_stats(
        &b"chr1\t0\t5\nchr1\t10\t20\nchr1\t30\t40\n"[..],
        &Config::default(),
        &Limits::new(1024, 2),
    )
    .unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::BedIo(ref e) if e.kind() == BedIoErrorKind::TooManyRecords { limit: 2 }
    ));
}

#[test]
fn config_parser_accepts_only_empty_object() {
    assert_eq!(parse_config(b"{}").unwrap(), Config {});
    assert_eq!(parse_config(b"  { \n\t } \r\n").unwrap(), Config {});
    for bad in [
        &b""[..],
        &b"[]"[..],
        &b"{\"distance\":0}"[..],
        &b"{} extra"[..],
        &[0xff, 0xfe],
    ] {
        assert!(matches!(parse_config(bad), Err(Error::InvalidConfig(_))));
    }
}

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

#[test]
fn randomized_exact_set_oracle_and_permutation_invariance() {
    let chroms = ["chr1", "chr2", "chr10", "chrM", "chrX"];
    let mut rng = Rng(0x1234_5678_9abc_def0);

    for _trial in 0..60 {
        let n = (rng.next_u64() % 40) as usize;
        let mut rows = Vec::with_capacity(n);
        let mut covered: BTreeSet<(&'static str, u64)> = BTreeSet::new();
        let mut lengths = Vec::with_capacity(n);

        for _ in 0..n {
            let c = chroms[(rng.next_u64() as usize) % chroms.len()];
            let s = rng.next_u64() % 80;
            let len = 1 + (rng.next_u64() % 15);
            let e = s + len;
            rows.push((c, s, e));
            lengths.push(len);
            for pos in s..e {
                covered.insert((c, pos));
            }
        }

        let mut bed = String::new();
        for &(c, s, e) in &rows {
            bed.push_str(&format!("{c}\t{s}\t{e}\n"));
        }
        let stats = summarize(bed.as_bytes());

        // Verify exact invariants against brute-force coordinate set oracle.
        assert_eq!(stats.interval_count, n as u64);
        assert_eq!(stats.merged_bases, covered.len() as u64);
        assert!(stats.merged_bases <= stats.total_bases);
        assert!(stats.merged_interval_count <= stats.interval_count);
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.total_bases).sum::<u64>(),
            stats.total_bases
        );
        assert_eq!(
            stats
                .chromosomes
                .iter()
                .map(|c| c.merged_bases)
                .sum::<u64>(),
            stats.merged_bases
        );
        assert_eq!(
            stats
                .chromosomes
                .iter()
                .map(|c| c.interval_count)
                .sum::<u64>(),
            stats.interval_count
        );
        assert_eq!(
            stats
                .chromosomes
                .iter()
                .map(|c| c.merged_interval_count)
                .sum::<u64>(),
            stats.merged_interval_count
        );

        if n == 0 {
            assert_eq!(stats.min_length, None);
            assert_eq!(stats.median_length, None);
            assert_eq!(stats.max_length, None);
        } else {
            lengths.sort_unstable();
            assert_eq!(stats.min_length, Some(lengths[0]));
            assert_eq!(stats.median_length, Some(lengths[(n - 1) / 2]));
            assert_eq!(stats.max_length, Some(lengths[n - 1]));
        }

        // Permutation invariance: reversed row order yields identical stats.
        rows.reverse();
        let mut bed_rev = String::new();
        for &(c, s, e) in &rows {
            bed_rev.push_str(&format!("{c}\t{s}\t{e}\n"));
        }
        let stats_rev = summarize(bed_rev.as_bytes());
        assert_eq!(stats, stats_rev);
        assert_eq!(stats.to_canonical_json(), stats_rev.to_canonical_json());
    }
}
