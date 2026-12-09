//! Conformance, invariant, randomized coordinate-set oracle, and edge-case
//! tests for `moonwater.bed-intersect` v0.1.0.

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;

use moonwater_bed_intersect::{intersect_intervals, parse_config, Config, Error, Limits, Mode};
use moonwater_bedio::ErrorKind as BedIoErrorKind;

fn run_intersect(a: &[u8], b: &[u8], mode: Mode) -> Vec<u8> {
    let cfg = Config::new(mode);
    let mut out = Vec::new();
    let r1 = intersect_intervals(a, b, &mut out, &cfg, &Limits::default()).unwrap();
    let mut out_chunked = Vec::new();
    let r2 = intersect_intervals(
        BufReader::with_capacity(1, a),
        BufReader::with_capacity(1, b),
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
fn hand_derived_all_three_modes_bookended_duplicates_and_ascii_order() {
    let a = b"# Primary query intervals\n\
              track name=\"query_a\"\n\
              chr2\t50\t80\ta_chr2_1\n\
              chr1\t10\t20\ta_chr1_1\n\
              chr1\t15\t30\ta_chr1_2\n\
              chr1\t30\t40\ta_chr1_bookend\n\
              chr1\t100\t120\ta_chr1_dup\n\
              chr1\t100\t120\ta_chr1_dup\n\
              chr10\t5\t15\ta_chr10_only\n";

    let b = b"# Target/mask intervals\n\
              browser position chr1:1-200\n\
              chr1\t25\t30\tb_chr1_left\n\
              chr1\t12\t18\tb_chr1_inner\n\
              chr1\t105\t110\tb_chr1_hit1\n\
              chr1\t112\t115\tb_chr1_hit2\n\
              chr2\t60\t70\tb_chr2_mid\n\
              chr2\t70\t90\tb_chr2_bookend\n\
              chr3\t0\t10\tb_chr3_unmatched\n";

    // Mode: intersect
    let out_intersect = run_intersect(a, b, Mode::Intersect);
    assert_eq!(
        std::str::from_utf8(&out_intersect).unwrap(),
        "chr1\t12\t18\nchr1\t25\t30\nchr1\t105\t110\nchr1\t112\t115\nchr2\t60\t80\n"
    );

    // Symmetry: intersect(A, B) == intersect(B, A)
    assert_eq!(run_intersect(b, a, Mode::Intersect), out_intersect);

    // Idempotence: intersect(out, out) == out
    assert_eq!(
        run_intersect(&out_intersect, &out_intersect, Mode::Intersect),
        out_intersect
    );

    // Mode: keep-a (book-ended [30, 40) does NOT overlap [25, 30); duplicate [100, 120) preserved once per A record)
    let out_keep = run_intersect(a, b, Mode::KeepA);
    assert_eq!(
        std::str::from_utf8(&out_keep).unwrap(),
        "chr1\t10\t20\nchr1\t15\t30\nchr1\t100\t120\nchr1\t100\t120\nchr2\t50\t80\n"
    );

    // Mode: exclude-a
    let out_exclude = run_intersect(a, b, Mode::ExcludeA);
    assert_eq!(
        std::str::from_utf8(&out_exclude).unwrap(),
        "chr1\t30\t40\nchr10\t5\t15\n"
    );
}

#[test]
fn bookended_intervals_never_falsely_overlap() {
    let a = b"chr1\t0\t10\nchr1\t20\t30\n";
    let b = b"chr1\t10\t20\n";
    assert_eq!(run_intersect(a, b, Mode::Intersect), b"");
    assert_eq!(run_intersect(a, b, Mode::KeepA), b"");
    assert_eq!(run_intersect(a, b, Mode::ExcludeA), a);

    // A spanning the book-ended seam in B ([0, 10) + [10, 20)) gets full [5, 15) in intersect mode.
    let a_span = b"chr1\t5\t15\n";
    let b_pair = b"chr1\t0\t10\nchr1\t10\t20\n";
    assert_eq!(
        run_intersect(a_span, b_pair, Mode::Intersect),
        b"chr1\t5\t15\n"
    );
    assert_eq!(run_intersect(a_span, b_pair, Mode::KeepA), b"chr1\t5\t15\n");
    assert_eq!(run_intersect(a_span, b_pair, Mode::ExcludeA), b"");
}

#[test]
fn empty_and_header_only_inputs_handle_all_modes() {
    let empty_a = b"# comment\ntrack name=\"empty\"\n\r\n";
    let non_empty = b"chr2\t5\t15\nchr1\t0\t10\n";

    // Empty A -> 0 bytes in all 3 modes.
    for mode in [Mode::Intersect, Mode::KeepA, Mode::ExcludeA] {
        assert_eq!(run_intersect(b"", non_empty, mode), b"");
        assert_eq!(run_intersect(empty_a, non_empty, mode), b"");
        assert_eq!(run_intersect(b"", b"", mode), b"");
    }

    // Non-empty A, empty B: intersect & keep-a -> empty; exclude-a -> sorted A.
    assert_eq!(run_intersect(non_empty, empty_a, Mode::Intersect), b"");
    assert_eq!(run_intersect(non_empty, empty_a, Mode::KeepA), b"");
    assert_eq!(
        run_intersect(non_empty, empty_a, Mode::ExcludeA),
        b"chr1\t0\t10\nchr2\t5\t15\n"
    );
}

#[test]
fn validates_both_streams_even_when_a_is_empty() {
    let err = intersect_intervals(
        &b""[..],
        &b"chr1\t50\t30\n"[..],
        Vec::new(),
        &Config::new(Mode::Intersect),
        &Limits::default(),
    )
    .unwrap_err();
    match err {
        Error::BedIo { port, source } => {
            assert_eq!(port, "b");
            assert!(matches!(
                source.kind(),
                BedIoErrorKind::EmptyOrInvertedInterval { start: 50, end: 30 }
            ));
        }
        other => panic!("expected BedIo error on port b, got {other:?}"),
    }
}

#[test]
fn rejects_compressed_malformed_and_limit_exceeded_inputs() {
    // Gzip magic on port a
    let err_gz = intersect_intervals(
        &[0x1f, 0x8b, 0x08, 0x00][..],
        &b"chr1\t0\t10\n"[..],
        Vec::new(),
        &Config::new(Mode::Intersect),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err_gz,
        Error::BedIo { port: "a", ref source } if source.kind() == BedIoErrorKind::CompressedInput
    ));

    // Empty interval start == end on port a
    let err_eq = intersect_intervals(
        &b"chr1\t10\t10\n"[..],
        &b"chr1\t0\t20\n"[..],
        Vec::new(),
        &Config::new(Mode::Intersect),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err_eq,
        Error::BedIo { port: "a", ref source }
            if matches!(source.kind(), BedIoErrorKind::EmptyOrInvertedInterval { start: 10, end: 10 })
    ));

    // max_records enforced per stream: 2 records in a, 3 in b with limit 2 -> rejected on port b
    let err_rec = intersect_intervals(
        &b"chr1\t0\t5\nchr1\t10\t15\n"[..],
        &b"chr1\t0\t5\nchr1\t10\t15\nchr1\t20\t25\n"[..],
        Vec::new(),
        &Config::new(Mode::Intersect),
        &Limits::new(Limits::DEFAULT_MAX_LINE_BYTES, 2),
    )
    .unwrap_err();
    assert!(err_rec.is_limit());
    assert!(matches!(
        err_rec,
        Error::BedIo { port: "b", ref source }
            if matches!(source.kind(), BedIoErrorKind::TooManyRecords { .. })
    ));

    // max_line_bytes limit
    let err_line = intersect_intervals(
        &b"chr1\t0\t1000000\textra_long_column\n"[..],
        &b"chr1\t0\t10\n"[..],
        Vec::new(),
        &Config::new(Mode::Intersect),
        &Limits::new(10, Limits::DEFAULT_MAX_RECORDS),
    )
    .unwrap_err();
    assert!(err_line.is_limit());
    assert!(matches!(
        err_line,
        Error::BedIo { port: "a", ref source }
            if matches!(source.kind(), BedIoErrorKind::LineTooLong { .. })
    ));
}

#[test]
fn config_parser_enforces_strict_schema() {
    assert_eq!(
        parse_config(br#"{"mode":"intersect"}"#).unwrap(),
        Config::new(Mode::Intersect)
    );
    assert_eq!(
        parse_config(br#" { "mode" : "keep-a" } "#).unwrap(),
        Config::new(Mode::KeepA)
    );
    assert_eq!(
        parse_config(br#"{"mode":"exclude-a"}"#).unwrap(),
        Config::new(Mode::ExcludeA)
    );

    for bad in [
        &b"{}"[..],
        &b"{\"mode\":\"subtract\"}"[..],
        &b"{\"mode\":123}"[..],
        &b"{\"mode\":\"intersect\",\"extra\":true}"[..],
        &b"{\"mode\":\"intersect\",\"mode\":\"keep-a\"}"[..],
        &b"{\"mode\":\"intersect\"} trailing"[..],
        &b"[]"[..],
        &[0xFF, 0xFE],
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {:?}",
            String::from_utf8_lossy(bad)
        );
    }
}

/// Deterministic xorshift64* PRNG for reproducible randomized property/oracle tests.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn range(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound
    }
}

fn format_bed(rows: &[(&str, u64, u64)]) -> Vec<u8> {
    let mut s = String::new();
    for &(c, st, en) in rows {
        s.push_str(&format!("{c}\t{st}\t{en}\n"));
    }
    s.into_bytes()
}

fn oracle_intersect_coord_set(a: &[(&str, u64, u64)], b: &[(&str, u64, u64)]) -> Vec<u8> {
    let mut set_a: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
    for &(c, s, e) in a {
        let entry = set_a.entry(c).or_default();
        for pos in s..e {
            entry.insert(pos);
        }
    }
    let mut set_b: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
    for &(c, s, e) in b {
        let entry = set_b.entry(c).or_default();
        for pos in s..e {
            entry.insert(pos);
        }
    }
    let mut out = String::new();
    for (chrom, coords_a) in &set_a {
        let Some(coords_b) = set_b.get(chrom) else {
            continue;
        };
        let mut common: Vec<u64> = coords_a.intersection(coords_b).copied().collect();
        common.sort_unstable();
        let mut i = 0;
        while i < common.len() {
            let start = common[i];
            let mut end = start + 1;
            while i + 1 < common.len() && common[i + 1] == end {
                i += 1;
                end += 1;
            }
            out.push_str(&format!("{chrom}\t{start}\t{end}\n"));
            i += 1;
        }
    }
    out.into_bytes()
}

fn oracle_filter_a(a: &[(&str, u64, u64)], b: &[(&str, u64, u64)], keep: bool) -> Vec<u8> {
    let mut sorted_a = a.to_vec();
    sorted_a.sort_by(|x, y| {
        x.0.as_bytes()
            .cmp(y.0.as_bytes())
            .then_with(|| x.1.cmp(&y.1))
            .then_with(|| x.2.cmp(&y.2))
    });
    let mut out = String::new();
    for &(ca, sa, ea) in &sorted_a {
        let overlaps = b
            .iter()
            .any(|&(cb, sb, eb)| cb == ca && sa.max(sb) < ea.min(eb));
        if overlaps == keep {
            out.push_str(&format!("{ca}\t{sa}\t{ea}\n"));
        }
    }
    out.into_bytes()
}

#[test]
fn randomized_exact_oracle_symmetry_conservation_and_permutation_invariance() {
    let chroms = ["chr1", "chr2", "chr10", "chrX"];
    let mut rng = Rng(0xDEAD_BEEF_CAFE_1234);

    for _trial in 0..80 {
        let na = rng.range(18) as usize;
        let nb = rng.range(18) as usize;
        let mut a = Vec::with_capacity(na);
        let mut b = Vec::with_capacity(nb);

        for _ in 0..na {
            let c = chroms[rng.range(chroms.len() as u64) as usize];
            let s = rng.range(40);
            let len = 1 + rng.range(15);
            a.push((c, s, s + len));
        }
        for _ in 0..nb {
            let c = chroms[rng.range(chroms.len() as u64) as usize];
            let s = rng.range(40);
            let len = 1 + rng.range(15);
            b.push((c, s, s + len));
        }

        let bytes_a = format_bed(&a);
        let bytes_b = format_bed(&b);

        // 1. Exact agreement with coordinate-set oracle for all 3 modes.
        let got_int = run_intersect(&bytes_a, &bytes_b, Mode::Intersect);
        let want_int = oracle_intersect_coord_set(&a, &b);
        assert_eq!(got_int, want_int);

        let got_keep = run_intersect(&bytes_a, &bytes_b, Mode::KeepA);
        let want_keep = oracle_filter_a(&a, &b, true);
        assert_eq!(got_keep, want_keep);

        let got_excl = run_intersect(&bytes_a, &bytes_b, Mode::ExcludeA);
        let want_excl = oracle_filter_a(&a, &b, false);
        assert_eq!(got_excl, want_excl);

        // 2. Symmetry of intersect(A, B) == intersect(B, A).
        assert_eq!(run_intersect(&bytes_b, &bytes_a, Mode::Intersect), got_int);

        // 3. Idempotence of intersect.
        assert_eq!(run_intersect(&got_int, &got_int, Mode::Intersect), got_int);

        // 4. Conservation law: sort(keep-a U exclude-a) == sort(A).
        let mut combined: Vec<&str> = std::str::from_utf8(&got_keep)
            .unwrap()
            .lines()
            .chain(std::str::from_utf8(&got_excl).unwrap().lines())
            .collect();
        let mut expected_all_a = a.clone();
        expected_all_a.sort_by(|x, y| {
            x.0.as_bytes()
                .cmp(y.0.as_bytes())
                .then_with(|| x.1.cmp(&y.1))
                .then_with(|| x.2.cmp(&y.2))
        });
        let expected_lines: Vec<String> = expected_all_a
            .iter()
            .map(|(c, s, e)| format!("{c}\t{s}\t{e}"))
            .collect();
        combined.sort_by(|x, y| {
            let mut px = x.split('\t');
            let mut py = y.split('\t');
            let cx = px.next().unwrap();
            let sx: u64 = px.next().unwrap().parse().unwrap();
            let ex: u64 = px.next().unwrap().parse().unwrap();
            let cy = py.next().unwrap();
            let sy: u64 = py.next().unwrap().parse().unwrap();
            let ey: u64 = py.next().unwrap().parse().unwrap();
            cx.as_bytes()
                .cmp(cy.as_bytes())
                .then_with(|| sx.cmp(&sy))
                .then_with(|| ex.cmp(&ey))
        });
        assert_eq!(combined.len(), expected_lines.len());
        for (got_l, want_l) in combined.iter().zip(expected_lines.iter()) {
            assert_eq!(*got_l, want_l.as_str());
        }

        // 5. Row-permutation invariance (reversed A and B).
        let mut a_rev = a.clone();
        a_rev.reverse();
        let mut b_rev = b.clone();
        b_rev.reverse();
        let bytes_a_rev = format_bed(&a_rev);
        let bytes_b_rev = format_bed(&b_rev);
        assert_eq!(
            run_intersect(&bytes_a_rev, &bytes_b_rev, Mode::Intersect),
            got_int
        );
        assert_eq!(
            run_intersect(&bytes_a_rev, &bytes_b_rev, Mode::KeepA),
            got_keep
        );
        assert_eq!(
            run_intersect(&bytes_a_rev, &bytes_b_rev, Mode::ExcludeA),
            got_excl
        );
    }
}
