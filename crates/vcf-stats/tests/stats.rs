//! Conformance, invariant, randomized property, and edge-case tests for `moonwater.vcf-stats` v0.1.0.

use std::io::BufReader;

use moonwater_vcf_stats::{compute_vcf_stats, parse_config, Config, Error, Limits, VcfStats};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;

fn summarize(input: &[u8]) -> VcfStats {
    let s1 = compute_vcf_stats(input, &Config::default(), &Limits::default()).unwrap();
    let s2 = compute_vcf_stats(
        BufReader::with_capacity(1, input),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(s1, s2, "1-byte BufReader diverged from slice");
    s1
}

#[test]
fn hand_derived_sample_and_header_only_fixtures() {
    let sample = include_bytes!("../fixtures/sample.vcf");
    let expected_sample = include_str!("../fixtures/expected-sample.json").trim();
    let s = summarize(sample);
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        expected_sample
    );
    assert_eq!(s.sample_count, 3);
    assert_eq!(s.chrom_count, 3);
    assert_eq!(s.record_count, 10);
    assert_eq!(s.pass_count, 7);
    assert_eq!(s.snp_count, 5);
    assert_eq!(s.ts_count, 3);
    assert_eq!(s.tv_count, 2);
    assert_eq!(s.indel_count, 2);
    assert_eq!(s.mnp_count, 1);
    assert_eq!(s.multiallelic_count, 1);
    assert_eq!(s.other_count, 5);
    assert!((s.ti_tv_ratio().unwrap() - 1.5).abs() < 1e-12);
    assert!((s.pass_rate().unwrap() - 0.7).abs() < 1e-12);

    let header_only = include_bytes!("../fixtures/header-only.vcf");
    let expected_header_only = include_str!("../fixtures/expected-header-only.json").trim();
    let sh = summarize(header_only);
    assert_eq!(
        std::str::from_utf8(&sh.to_canonical_json()).unwrap(),
        expected_header_only
    );
    assert_eq!(sh.sample_count, 2);
    assert_eq!(sh.record_count, 0);
    assert_eq!(sh.ti_tv_ratio(), None);
    assert_eq!(sh.pass_rate(), None);
}

#[test]
fn classifies_all_twelve_snp_pairs_mnps_indels_breakends_and_case_variants() {
    let input = b"##fileformat=VCFv4.2\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                  chr1\t1\t.\tA\tG\t.\tPASS\t.\n\
                  chr1\t2\t.\tG\tA\t.\tPASS\t.\n\
                  chr1\t3\t.\tC\tT\t.\tPASS\t.\n\
                  chr1\t4\t.\tT\tC\t.\tPASS\t.\n\
                  chr1\t5\t.\tA\tC\t.\tPASS\t.\n\
                  chr1\t6\t.\tA\tT\t.\tPASS\t.\n\
                  chr1\t7\t.\tC\tA\t.\tPASS\t.\n\
                  chr1\t8\t.\tC\tG\t.\tPASS\t.\n\
                  chr1\t9\t.\tG\tC\t.\tPASS\t.\n\
                  chr1\t10\t.\tG\tT\t.\tPASS\t.\n\
                  chr1\t11\t.\tT\tA\t.\tPASS\t.\n\
                  chr1\t12\t.\tT\tG\t.\tPASS\t.\n\
                  chr1\t13\t.\tAc\taC\t.\tPASS\t.\n\
                  chr1\t14\t.\tAc\tGt\t.\tPASS\t.\n\
                  chr1\t15\t.\tA\tA[chr2:100[\t.\tPASS\t.\n\
                  chr1\t16\t.\tA\t]chr2:100]A\t.\tPASS\t.\n\
                  chr1\t17\t.\tG\tA,.\t.\tpass\t.\n";
    let s = summarize(input);
    assert_eq!(s.sample_count, 0);
    assert_eq!(s.record_count, 17);
    // Record 17 has lowercase "pass", which is NOT exact "PASS".
    assert_eq!(s.pass_count, 16);
    // 4 Ts + 8 Tv from records 1..12, plus 1 Ts (G->A) in record 17.
    assert_eq!(s.snp_count, 13);
    assert_eq!(s.ts_count, 5);
    assert_eq!(s.tv_count, 8);
    assert_eq!(s.indel_count, 0);
    // Record 14 (Ac -> Gt) is MNP; record 13 (Ac -> aC) is case-insensitive equal -> Other.
    assert_eq!(s.mnp_count, 1);
    assert_eq!(s.multiallelic_count, 1);
    // Record 13 (equal), 15 (breakend), 16 (breakend), 17 ('.' allele) = 4.
    assert_eq!(s.other_count, 4);
}

#[test]
fn json_escapes_quotes_and_backslashes_in_chrom_names() {
    let input = b"##fileformat=VCFv4.2\n\
                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                  chr\"1\\a\t10\t.\tA\tG\t.\tPASS\t.\n";
    let s = summarize(input);
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        r#"{"chromCount":1,"chromosomes":[{"chrom":"chr\"1\\a","indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":0,"passCount":1,"recordCount":1,"snpCount":1,"tsCount":1,"tvCount":0}],"indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":0,"passCount":1,"recordCount":1,"sampleCount":0,"snpCount":1,"tsCount":1,"tvCount":0}"#
    );
}

#[test]
fn rejects_malformed_vcf_compressed_empty_and_limits() {
    let missing_hdr = include_bytes!("../fixtures/invalid-missing-header.vcf");
    let err =
        compute_vcf_stats(&missing_hdr[..], &Config::default(), &Limits::default()).unwrap_err();
    assert!(matches!(
        err,
        Error::VcfIo(ref e) if e.kind() == VcfIoErrorKind::MissingHeader
    ));

    let pos_zero = include_bytes!("../fixtures/invalid-pos-zero.vcf");
    let err = compute_vcf_stats(&pos_zero[..], &Config::default(), &Limits::default()).unwrap_err();
    assert!(matches!(
        err,
        Error::VcfIo(ref e) if e.kind() == VcfIoErrorKind::InvalidPos
    ));

    let err = compute_vcf_stats(&b""[..], &Config::default(), &Limits::default()).unwrap_err();
    assert!(matches!(
        err,
        Error::VcfIo(ref e) if e.kind() == VcfIoErrorKind::EmptyInput
    ));

    let err = compute_vcf_stats(
        &b"\x1f\x8b\x08\x00"[..],
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::VcfIo(ref e) if e.kind() == VcfIoErrorKind::CompressedInput
    ));

    let sample = include_bytes!("../fixtures/sample.vcf");
    let err = compute_vcf_stats(
        &sample[..],
        &Config::default(),
        &Limits::new(1024 * 1024, 3),
    )
    .unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::VcfIo(ref e) if e.kind() == VcfIoErrorKind::TooManyRecords { limit: 3 }
    ));
}

#[test]
fn config_parser_accepts_only_empty_object() {
    assert_eq!(parse_config(b"{}").unwrap(), Config {});
    assert_eq!(parse_config(b"  { \n\t } \r\n").unwrap(), Config {});
    for bad in [
        &b""[..],
        &b"[]"[..],
        &b"{\"passOnly\":true}"[..],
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
fn randomized_conservation_invariants_and_permutation_invariance() {
    let chroms = ["chr1", "chr2", "chr10", "chrM", "chrX"];
    let refs = ["A", "C", "G", "T", "a", "AC", "ATG", "N"];
    let alts = [
        "A",
        "C",
        "G",
        "T",
        "g",
        "AC",
        "GT",
        "AT",
        "ATGC",
        ".",
        "*",
        "<DEL>",
        "N",
        "A[chr2:1[",
    ];
    let filters = ["PASS", "LowQual", ".", "PASS;LowQual", "pass"];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);

    for _trial in 0..60 {
        let n = (rng.next_u64() % 40) as usize;
        let n_samples = (rng.next_u64() % 4) as usize;
        let mut header =
            String::from("##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO");
        if n_samples > 0 {
            header.push_str("\tFORMAT");
            for s in 0..n_samples {
                header.push_str(&format!("\tS{s}"));
            }
        }
        header.push('\n');

        let mut rows = Vec::with_capacity(n);
        let mut expected_alt_slots: u64 = 0;

        for i in 0..n {
            let chrom = chroms[(rng.next_u64() as usize) % chroms.len()];
            let pos = (i as u64) + 1;
            let ref_a = refs[(rng.next_u64() as usize) % refs.len()];
            let k = 1 + ((rng.next_u64() % 3) as usize);
            let alt_raw = if rng.next_u64().is_multiple_of(10) {
                expected_alt_slots += 1;
                ".".to_string()
            } else {
                expected_alt_slots += k as u64;
                let mut parts = Vec::with_capacity(k);
                for _ in 0..k {
                    parts.push(alts[(rng.next_u64() as usize) % alts.len()]);
                }
                parts.join(",")
            };
            let filter = filters[(rng.next_u64() as usize) % filters.len()];
            let mut row = format!("{chrom}\t{pos}\t.\t{ref_a}\t{alt_raw}\t.\t{filter}\t.");
            if n_samples > 0 {
                row.push_str("\tGT");
                for _ in 0..n_samples {
                    row.push_str("\t0/1");
                }
            }
            row.push('\n');
            rows.push(row);
        }

        let mut vcf = header.clone();
        for row in &rows {
            vcf.push_str(row);
        }
        let stats = summarize(vcf.as_bytes());

        // Exact conservation invariants.
        assert_eq!(stats.sample_count, n_samples as u64);
        assert_eq!(stats.record_count, n as u64);
        assert_eq!(stats.chrom_count, stats.chromosomes.len() as u64);
        assert!(stats.pass_count <= stats.record_count);
        assert!(stats.multiallelic_count <= stats.record_count);
        assert_eq!(stats.ts_count + stats.tv_count, stats.snp_count);
        assert_eq!(
            stats.snp_count + stats.indel_count + stats.mnp_count + stats.other_count,
            expected_alt_slots
        );
        assert_eq!(
            stats
                .chromosomes
                .iter()
                .map(|c| c.record_count)
                .sum::<u64>(),
            stats.record_count
        );
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.pass_count).sum::<u64>(),
            stats.pass_count
        );
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.snp_count).sum::<u64>(),
            stats.snp_count
        );
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.ts_count).sum::<u64>(),
            stats.ts_count
        );
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.tv_count).sum::<u64>(),
            stats.tv_count
        );
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.indel_count).sum::<u64>(),
            stats.indel_count
        );
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.mnp_count).sum::<u64>(),
            stats.mnp_count
        );
        assert_eq!(
            stats
                .chromosomes
                .iter()
                .map(|c| c.multiallelic_count)
                .sum::<u64>(),
            stats.multiallelic_count
        );
        assert_eq!(
            stats.chromosomes.iter().map(|c| c.other_count).sum::<u64>(),
            stats.other_count
        );
        // Chromosomes sorted ascending by ASCII byte order.
        for pair in stats.chromosomes.windows(2) {
            assert!(pair[0].chrom.as_bytes() < pair[1].chrom.as_bytes());
        }

        // Permutation invariance: reversed row order yields byte-identical canonical JSON.
        rows.reverse();
        let mut vcf_rev = header;
        for row in &rows {
            vcf_rev.push_str(row);
        }
        let stats_rev = summarize(vcf_rev.as_bytes());
        assert_eq!(stats, stats_rev);
        assert_eq!(stats.to_canonical_json(), stats_rev.to_canonical_json());
    }
}
