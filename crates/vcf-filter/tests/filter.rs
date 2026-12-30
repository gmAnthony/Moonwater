use std::io::BufReader;

use moonwater_vcf_filter::{
    exact_qual_ge, filter_vcf, keep_record, parse_config, Config, Error, InvalidQualError, Limits,
    MissingFormatPolicy, MissingQualPolicy, VariantType, VcfFilterStream,
};
use moonwater_vcfio::{ErrorKind as VcfIoErrorKind, VcfReader, VcfRecord};

const SAMPLE_VCF: &[u8] = include_bytes!("../fixtures/sample.vcf");
const EXPECTED_PASS_SNPS: &[u8] = include_bytes!("../fixtures/expected-pass-snps.vcf");
const EXPECTED_BIALLELIC_Q30: &[u8] = include_bytes!("../fixtures/expected-biallelic-q30.vcf");
const HEADER_ONLY_VCF: &[u8] = include_bytes!("../fixtures/header-only.vcf");
const EXPECTED_HEADER_ONLY: &[u8] = include_bytes!("../fixtures/expected-header-only.vcf");
const INVALID_QUAL_VCF: &[u8] = include_bytes!("../fixtures/invalid-qual.vcf");
const INVALID_MISSING_HEADER_VCF: &[u8] = include_bytes!("../fixtures/invalid-missing-header.vcf");

#[test]
fn hand_derived_fixtures_and_one_byte_bufreader_chunk_invariance() {
    let pass_snps_cfg = Config {
        pass_only: true,
        biallelic_only: false,
        variant_type: VariantType::Snp,
        min_qual: 0,
        missing_qual_policy: MissingQualPolicy::Keep,
        chrom: String::new(),
        ..Config::default()
    };
    let mut out1 = Vec::new();
    let r1 = filter_vcf(SAMPLE_VCF, &mut out1, &pass_snps_cfg, &Limits::default()).unwrap();
    assert_eq!(out1, EXPECTED_PASS_SNPS);
    assert_eq!(r1.records_read, 12);
    assert_eq!(r1.records_kept, 5);
    assert_eq!(r1.records_dropped, 7);

    // 1-byte BufReader chunk invariance.
    let mut out1_chunked = Vec::new();
    let r1_chunked = filter_vcf(
        BufReader::with_capacity(1, SAMPLE_VCF),
        &mut out1_chunked,
        &pass_snps_cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out1_chunked, out1);
    assert_eq!(r1_chunked, r1);

    let biallelic_q30_cfg = Config {
        pass_only: true,
        biallelic_only: true,
        variant_type: VariantType::All,
        min_qual: 30,
        missing_qual_policy: MissingQualPolicy::Drop,
        chrom: String::new(),
        ..Config::default()
    };
    let mut out2 = Vec::new();
    let r2 = filter_vcf(
        BufReader::with_capacity(1, SAMPLE_VCF),
        &mut out2,
        &biallelic_q30_cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out2, EXPECTED_BIALLELIC_Q30);
    assert_eq!(r2.records_read, 12);
    assert_eq!(r2.records_kept, 5);
    assert_eq!(r2.records_dropped, 7);

    // Header-only VCF preserves full header verbatim.
    let mut out_hdr = Vec::new();
    let r_hdr = filter_vcf(
        HEADER_ONLY_VCF,
        &mut out_hdr,
        &biallelic_q30_cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_hdr, EXPECTED_HEADER_ONLY);
    assert_eq!(r_hdr.records_read, 0);
    assert_eq!(r_hdr.records_kept, 0);
    assert_eq!(r_hdr.records_dropped, 0);

    // All rows filtered out still emits the validated header.
    let mut out_none = Vec::new();
    let none_cfg = Config {
        chrom: "chrNoMatch".to_string(),
        ..Config::default()
    };
    let r_none = filter_vcf(SAMPLE_VCF, &mut out_none, &none_cfg, &Limits::default()).unwrap();
    assert_eq!(r_none.records_read, 12);
    assert_eq!(r_none.records_kept, 0);
    assert_eq!(r_none.records_dropped, 12);
    let expected_sample_header: Vec<u8> = SAMPLE_VCF
        .split(|&b| b == b'\n')
        .take(5)
        .flat_map(|line| line.iter().copied().chain(std::iter::once(b'\n')))
        .collect();
    assert_eq!(out_none, expected_sample_header);
}

#[test]
fn default_config_is_exact_identity_passthrough_and_normalizes_crlf() {
    let mut out = Vec::new();
    let report = filter_vcf(SAMPLE_VCF, &mut out, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, SAMPLE_VCF);
    assert_eq!(report.records_read, 12);
    assert_eq!(report.records_kept, 12);
    assert_eq!(report.records_dropped, 0);

    // CRLF input normalizes cleanly to LF.
    let crlf: Vec<u8> = SAMPLE_VCF
        .iter()
        .flat_map(|&b| {
            if b == b'\n' {
                vec![b'\r', b'\n']
            } else {
                vec![b]
            }
        })
        .collect();
    let mut out_crlf = Vec::new();
    filter_vcf(
        BufReader::with_capacity(1, crlf.as_slice()),
        &mut out_crlf,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_crlf, SAMPLE_VCF);
}

#[test]
fn exact_decimal_qual_comparison_has_zero_float_drift() {
    // Missing QUAL `.`
    assert_eq!(exact_qual_ge(".", 0), Ok(None));
    assert_eq!(exact_qual_ge(".", 1_000_000_000), Ok(None));

    // Precision boundary that rounds to 30.0 in IEEE-754 f64!
    assert_eq!(exact_qual_ge("29.9999999999999999", 30), Ok(Some(false)));
    assert_eq!(
        exact_qual_ge("29.999999999999999999999999999999", 30),
        Ok(Some(false))
    );
    assert_eq!(exact_qual_ge("30.000", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("30.", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("00030.000", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("30.00000000000000000001", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("30.5", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("30.5", 31), Ok(Some(false)));

    // Scientific notation exact comparisons
    assert_eq!(exact_qual_ge("3e1", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("3E+1", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("300e-1", 30), Ok(Some(true)));
    assert_eq!(exact_qual_ge("2.99999e1", 30), Ok(Some(false)));
    assert_eq!(
        exact_qual_ge("2.99999999999999999999e1", 30),
        Ok(Some(false))
    );
    assert_eq!(exact_qual_ge("3.5E+2", 350), Ok(Some(true)));
    assert_eq!(exact_qual_ge("3.5E+2", 351), Ok(Some(false)));
    assert_eq!(exact_qual_ge("1e-2", 0), Ok(Some(true)));
    assert_eq!(exact_qual_ge("1e-2", 1), Ok(Some(false)));
    assert_eq!(exact_qual_ge(".5", 0), Ok(Some(true)));
    assert_eq!(exact_qual_ge(".5", 1), Ok(Some(false)));
    assert_eq!(exact_qual_ge("10.0e-1", 1), Ok(Some(true)));
    assert_eq!(
        exact_qual_ge("9.99999999999999999999e-1", 1),
        Ok(Some(false))
    );

    // Zero and extreme exponents
    assert_eq!(exact_qual_ge("0", 0), Ok(Some(true)));
    assert_eq!(exact_qual_ge("0.000", 0), Ok(Some(true)));
    assert_eq!(exact_qual_ge("0e999999999999999999999", 0), Ok(Some(true)));
    assert_eq!(exact_qual_ge("0e999999999999999999999", 1), Ok(Some(false)));
    assert_eq!(
        exact_qual_ge("1e999999999999999999999", 1_000_000_000),
        Ok(Some(true))
    );
    assert_eq!(
        exact_qual_ge("1e-999999999999999999999", 1),
        Ok(Some(false))
    );
    assert_eq!(exact_qual_ge("1e-999999999999999999999", 0), Ok(Some(true)));
    assert_eq!(exact_qual_ge("1000000000", 1_000_000_000), Ok(Some(true)));
    assert_eq!(
        exact_qual_ge("999999999.999999999999", 1_000_000_000),
        Ok(Some(false))
    );

    // Invalid QUAL syntax rejected
    for bad in [
        "", "-0", "-1", "-0.5", "+30", "NaN", "nan", "Inf", "inf", "Infinity", "abc", "1e", "1e+",
        "1e-", ".e1", "1.2.3", "1_000", "0x10", "30 ", " 30", "1e1e1",
    ] {
        assert_eq!(
            exact_qual_ge(bad, 0),
            Err(InvalidQualError),
            "expected Err for {bad:?}"
        );
    }
}

#[test]
fn strict_variant_type_and_chrom_and_missing_qual_semantics() {
    let vcf = b"##fileformat=VCFv4.2\n\
                #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                chr1\t10\t.snp\tA\tG\t50\tPASS\t.\n\
                chr1\t20\t.multisnp\tA\tG,T\t50\tPASS\t.\n\
                chr1\t30\t.mixed\tA\tG,AT\t50\tPASS\t.\n\
                chr1\t40\t.indel\tAT\tA,ATG\t50\tPASS\t.\n\
                chr1\t50\t.mnp\tAC\tGT,TG\t50\tPASS\t.\n\
                chr1\t60\t.mono\tG\t.\t50\tPASS\t.\n\
                chr1\t70\t.sym\tA\t<DEL>,*\t50\tPASS\t.\n\
                chr1\t80\t.same\tA\ta\t50\tPASS\t.\n\
                chr1\t90\t.iupac\tN\tA\t50\tPASS\t.\n\
                chr2\t10\t.c2\tC\tT\t.\tPASS\t.\n";

    let run = |cfg: Config| -> Vec<String> {
        let mut out = Vec::new();
        filter_vcf(&vcf[..], &mut out, &cfg, &Limits::default()).unwrap();
        let text = String::from_utf8(out).unwrap();
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split('\t').nth(2).unwrap().to_string())
            .collect()
    };

    assert_eq!(
        run(Config {
            variant_type: VariantType::Snp,
            ..Config::default()
        }),
        vec![".snp", ".multisnp", ".c2"]
    );
    assert_eq!(
        run(Config {
            variant_type: VariantType::Indel,
            ..Config::default()
        }),
        vec![".indel"]
    );
    assert_eq!(
        run(Config {
            variant_type: VariantType::Mnp,
            ..Config::default()
        }),
        vec![".mnp"]
    );
    assert_eq!(
        run(Config {
            variant_type: VariantType::Other,
            ..Config::default()
        }),
        vec![".mono", ".sym", ".same", ".iupac"]
    );
    assert_eq!(
        run(Config {
            chrom: "chr2".to_string(),
            missing_qual_policy: MissingQualPolicy::Keep,
            min_qual: 100,
            ..Config::default()
        }),
        vec![".c2"]
    );
    assert_eq!(
        run(Config {
            chrom: "chr2".to_string(),
            missing_qual_policy: MissingQualPolicy::Drop,
            min_qual: 0,
            ..Config::default()
        }),
        Vec::<String>::new()
    );
    // Case-sensitive chromosome filter
    assert_eq!(
        run(Config {
            chrom: "CHR2".to_string(),
            ..Config::default()
        }),
        Vec::<String>::new()
    );
}

#[test]
fn rejects_invalid_qual_malformed_vcf_and_limits() {
    // Negative QUAL rejected even with default (identity) config!
    let mut out = Vec::new();
    let err = filter_vcf(
        INVALID_QUAL_VCF,
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(!err.is_limit());
    match err {
        Error::InvalidQual {
            line,
            record,
            value,
        } => {
            assert_eq!(line, 3);
            assert_eq!(record, 0);
            assert_eq!(value, "-5.0");
        }
        other => panic!("expected InvalidQual, got {other:?}"),
    }

    // Missing #CHROM header rejected via vcfio
    let err2 = filter_vcf(
        INVALID_MISSING_HEADER_VCF,
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err2,
        Error::VcfIo(ref e) if e.kind() == VcfIoErrorKind::MissingHeader
    ));

    // Compressed input rejected
    let err3 = filter_vcf(
        &b"\x1f\x8b\x08\x00gzip"[..],
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err3,
        Error::VcfIo(ref e) if e.kind() == VcfIoErrorKind::CompressedInput
    ));

    // Limits enforced cleanly
    let err_lim = filter_vcf(
        SAMPLE_VCF,
        &mut Vec::new(),
        &Config::default(),
        &Limits::new(1024, 3),
    )
    .unwrap_err();
    assert!(err_lim.is_limit());
    assert!(matches!(
        err_lim,
        Error::VcfIo(ref e) if matches!(e.kind(), VcfIoErrorKind::TooManyRecords { limit: 3 })
    ));
}

#[test]
fn config_parser_strictly_validates_all_fields() {
    let valid = br#"{
        "passOnly": true,
        "biallelicOnly": false,
        "variantType": "indel",
        "minQual": 30,
        "missingQualPolicy": "drop",
        "chrom": "chr1"
    }"#;
    let parsed = parse_config(valid).unwrap();
    assert_eq!(
        parsed,
        Config {
            pass_only: true,
            biallelic_only: false,
            variant_type: VariantType::Indel,
            min_qual: 30,
            missing_qual_policy: MissingQualPolicy::Drop,
            chrom: "chr1".to_string(),
            ..Config::default()
        }
    );

    let bad_configs: [&[u8]; 14] = [
        b"{}",
        b"[]",
        b"not json",
        // Missing field (chrom)
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep"}"#,
        // Unknown key
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":"","extra":1}"#,
        // Duplicate key
        br#"{"passOnly":false,"passOnly":true,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":""}"#,
        // Invalid variantType
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"sv","minQual":0,"missingQualPolicy":"keep","chrom":""}"#,
        // Invalid missingQualPolicy
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"zero","chrom":""}"#,
        // Float minQual
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":30.5,"missingQualPolicy":"keep","chrom":""}"#,
        // Negative minQual
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":-1,"missingQualPolicy":"keep","chrom":""}"#,
        // minQual above max bound
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":1000000001,"missingQualPolicy":"keep","chrom":""}"#,
        // Whitespace in chrom
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":"chr 1"}"#,
        // Non-boolean passOnly
        br#"{"passOnly":"true","biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":""}"#,
        // Trailing bytes
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":""} trailing"#,
    ];
    for raw in bad_configs {
        assert!(
            matches!(parse_config(raw), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {}",
            String::from_utf8_lossy(raw)
        );
    }

    // Over-length chrom (> 256 bytes) rejected
    let long_chrom = format!(
        r#"{{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":"{}"}}"#,
        "a".repeat(257)
    );
    assert!(matches!(
        parse_config(long_chrom.as_bytes()),
        Err(Error::InvalidConfig(_))
    ));
}

#[test]
fn randomized_property_invariants_and_idempotence() {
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
        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[(self.next() as usize) % items.len()]
        }
    }

    let chroms = ["chr1", "chr2", "chr10", "chrX"];
    let ref_alts = [
        ("A", "G"),
        ("C", "T"),
        ("A", "C,G"),
        ("A", "G,AT"),
        ("AT", "A"),
        ("AC", "GT"),
        ("G", "."),
        ("A", "<DEL>"),
        ("N", "A"),
        ("T", "t"),
    ];
    let quals = [
        ".",
        "0",
        "12.5",
        "29.9999999999999999",
        "30",
        "30.0",
        "3e1",
        "2.9999e1",
        "100.25",
    ];
    let filters = ["PASS", "LowQual", ".", "PASS;LowQual", "pass"];
    let variant_types = [
        VariantType::All,
        VariantType::Snp,
        VariantType::Indel,
        VariantType::Mnp,
        VariantType::Other,
    ];
    let missing_policies = [MissingQualPolicy::Keep, MissingQualPolicy::Drop];

    let mut rng = Rng(0x5EED_CAFE_1234_5678);

    for trial in 0..40 {
        let n = (rng.next() % 50) as usize;
        let mut vcf = String::from(
            "##fileformat=VCFv4.2\n\
             ##source=moonwater-prop-test\n\
             #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        );
        for i in 0..n {
            let c = *rng.pick(&chroms);
            let (r, a) = *rng.pick(&ref_alts);
            let q = *rng.pick(&quals);
            let f = *rng.pick(&filters);
            vcf.push_str(&format!("{c}\t{}\t.\t{r}\t{a}\t{q}\t{f}\t.\n", i + 1));
        }

        let cfg = Config {
            pass_only: rng.next().is_multiple_of(2),
            biallelic_only: rng.next().is_multiple_of(2),
            variant_type: *rng.pick(&variant_types),
            min_qual: *rng.pick(&[0, 10, 30, 50, 100]),
            missing_qual_policy: *rng.pick(&missing_policies),
            chrom: if rng.next().is_multiple_of(3) {
                (*rng.pick(&chroms)).to_string()
            } else {
                String::new()
            },
            ..Config::default()
        };

        let mut filtered = Vec::new();
        let rep = filter_vcf(vcf.as_bytes(), &mut filtered, &cfg, &Limits::default()).unwrap();
        assert_eq!(rep.records_read, n as u64);
        assert_eq!(rep.records_kept + rep.records_dropped, rep.records_read);

        // Re-parse filtered output with vcfio: every kept record must satisfy keep_record == true.
        let mut reader = VcfReader::new(filtered.as_slice()).unwrap();
        assert_eq!(reader.header().meta_line_count, 2);
        let mut rec = VcfRecord::default();
        let mut reparsed_count = 0u64;
        while reader.read_record(&mut rec).unwrap() {
            assert_eq!(
                keep_record(&rec, &cfg),
                Ok(true),
                "trial {trial}: emitted record violated config {cfg:?}: {rec:?}"
            );
            reparsed_count += 1;
        }
        assert_eq!(reparsed_count, rep.records_kept);

        // Idempotence: filtering the output a second time yields identical bytes.
        let mut filtered_twice = Vec::new();
        let rep2 = filter_vcf(
            BufReader::with_capacity(1, filtered.as_slice()),
            &mut filtered_twice,
            &cfg,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(filtered_twice, filtered);
        assert_eq!(rep2.records_kept, rep.records_kept);
        assert_eq!(rep2.records_dropped, 0);
    }
}

fn make_multi_batch_vcf(target_bytes: usize, crlf: bool) -> Vec<u8> {
    let eol = if crlf { "\r\n" } else { "\n" };
    let chroms = ["chr1", "chr2", "chr10", "chr22", "chrX"];
    let ref_alts = [
        ("A", "G"),
        ("C", "T"),
        ("a", "t"),
        ("A", "G,C"),
        ("A", "G,AT"),
        ("AT", "A"),
        ("C", "CGT"),
        ("AC", "GT"),
        ("G", "."),
        ("A", "<DEL>"),
        ("N", "A"),
        ("T", "t"),
    ];
    let quals = [
        ".",
        "0",
        "12.5",
        "29.9999999999999999",
        "30",
        "30.0000000000000001",
        "3e1",
        "2.9999e1",
        "100.25",
    ];
    let filters = ["PASS", "PASS", "LowQual", ".", "PASS;LowQual"];

    let mut out = Vec::with_capacity(target_bytes + 4096);
    out.extend_from_slice(format!("##fileformat=VCFv4.2{eol}").as_bytes());
    out.extend_from_slice(format!("##source=moonwater-parallel-filter-test{eol}").as_bytes());
    out.extend_from_slice(
        format!("#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2{eol}").as_bytes(),
    );

    let mut idx = 0usize;
    while out.len() < target_bytes {
        let chrom = chroms[idx % chroms.len()];
        let (r, a) = ref_alts[(idx * 5 + idx / 7) % ref_alts.len()];
        let q = quals[(idx * 3 + idx / 11) % quals.len()];
        let f = filters[idx % filters.len()];
        out.extend_from_slice(
            format!(
                "{chrom}\t{}\trs{idx}\t{r}\t{a}\t{q}\t{f}\tDP={}\tGT\t0/1\t1/1{eol}",
                idx + 1,
                10 + (idx % 90)
            )
            .as_bytes(),
        );
        idx += 1;
    }
    out
}

#[test]
fn parallel_threads_match_single_thread_bit_for_bit() {
    // threads = 0 must be rejected with InvalidConfig across all targets.
    let err0 = filter_vcf(
        SAMPLE_VCF,
        &mut Vec::new(),
        &Config::default(),
        &Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert!(matches!(err0, Error::InvalidConfig(_)));

    // Header-only VCF across threads = 1, 2, 4, 8.
    let hdr_only = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
    let mut hdr_exp = Vec::new();
    let hdr_rep_exp = filter_vcf(
        &hdr_only[..],
        &mut hdr_exp,
        &Config::default(),
        &Limits::default().with_threads(1),
    )
    .unwrap();
    for threads in [2usize, 4, 8] {
        let mut hdr_act = Vec::new();
        let hdr_rep_act = filter_vcf(
            &hdr_only[..],
            &mut hdr_act,
            &Config::default(),
            &Limits::default().with_threads(threads),
        )
        .unwrap();
        assert_eq!(hdr_rep_act, hdr_rep_exp);
        assert_eq!(hdr_act, hdr_exp);
    }

    // Multi-MB VCF across diverse filter configs (including 0-match header preservation) and LF/CRLF.
    let configs = [
        Config::default(),
        Config {
            pass_only: true,
            biallelic_only: true,
            variant_type: VariantType::Snp,
            min_qual: 30,
            missing_qual_policy: MissingQualPolicy::Drop,
            chrom: String::new(),
            ..Config::default()
        },
        Config {
            pass_only: false,
            biallelic_only: false,
            variant_type: VariantType::Indel,
            min_qual: 10,
            missing_qual_policy: MissingQualPolicy::Keep,
            chrom: "chr10".to_string(),
            ..Config::default()
        },
        Config {
            pass_only: true,
            biallelic_only: false,
            variant_type: VariantType::Mnp,
            min_qual: 30,
            missing_qual_policy: MissingQualPolicy::Keep,
            chrom: String::new(),
            ..Config::default()
        },
        Config {
            pass_only: false,
            biallelic_only: false,
            variant_type: VariantType::Other,
            min_qual: 0,
            missing_qual_policy: MissingQualPolicy::Drop,
            chrom: String::new(),
            ..Config::default()
        },
        // 0-match filter (header preserved verbatim)
        Config {
            pass_only: false,
            biallelic_only: false,
            variant_type: VariantType::All,
            min_qual: 0,
            missing_qual_policy: MissingQualPolicy::Keep,
            chrom: "chrNoSuchChrom".to_string(),
            ..Config::default()
        },
    ];

    for crlf in [false, true] {
        let vcf = make_multi_batch_vcf(1_200_000, crlf);
        for cfg in &configs {
            let mut expected = Vec::new();
            let exp_rep = filter_vcf(
                &vcf[..],
                &mut expected,
                cfg,
                &Limits::default().with_threads(1),
            )
            .unwrap();
            for threads in [2usize, 4, 8] {
                let mut actual = Vec::new();
                let act_rep = filter_vcf(
                    &vcf[..],
                    &mut actual,
                    cfg,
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
    }

    // 1-byte BufReader chunk invariance under threads = 4.
    let cfg = Config {
        pass_only: true,
        biallelic_only: true,
        variant_type: VariantType::All,
        min_qual: 30,
        missing_qual_policy: MissingQualPolicy::Drop,
        chrom: String::new(),
        ..Config::default()
    };
    let mut exp_sample = Vec::new();
    let exp_rep = filter_vcf(
        SAMPLE_VCF,
        &mut exp_sample,
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap();
    let mut act_sample = Vec::new();
    let act_rep = filter_vcf(
        BufReader::with_capacity(1, SAMPLE_VCF),
        &mut act_sample,
        &cfg,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(act_rep, exp_rep);
    assert_eq!(act_sample, exp_sample);
}

#[test]
fn parallel_error_precedence_matches_single_thread_across_batches() {
    let cfg = Config::default();

    // Helper: append ~300 KiB of valid records to push subsequent records into a new 256 KiB batch.
    let append_valid_pad = |buf: &mut Vec<u8>, start_pos: usize| -> usize {
        let mut pos = start_pos;
        let target = buf.len() + 300_000;
        while buf.len() < target {
            buf.extend_from_slice(
                format!("chr1\t{pos}\t.\tA\tG\t50\tPASS\tDP=40;INFO=PADDING_PAYLOAD_BYTES\tGT\t0/1\t1/1\n")
                    .as_bytes(),
            );
            pos += 1;
        }
        pos
    };

    let header =
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n";

    // 1. Multiple InvalidQual errors across distinct batches -> earliest record wins.
    let mut multi_qual = Vec::from(&header[..]);
    let p1 = append_valid_pad(&mut multi_qual, 1);
    multi_qual.extend_from_slice(
        format!("chr1\t{p1}\t.\tA\tG\t-1.5\tPASS\t.\tGT\t0/1\t1/1\n").as_bytes(),
    );
    let p2 = append_valid_pad(&mut multi_qual, p1 + 1);
    multi_qual
        .extend_from_slice(format!("chr1\t{p2}\t.\tA\tG\tNaN\tPASS\t.\tGT\t0/1\t1/1\n").as_bytes());

    let exp_multi = filter_vcf(
        &multi_qual[..],
        &mut Vec::new(),
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(
        exp_multi,
        Error::InvalidQual { ref value, .. } if value == "-1.5"
    ));
    for threads in [2usize, 4, 8] {
        let act = filter_vcf(
            &multi_qual[..],
            &mut Vec::new(),
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_multi.to_string());
    }

    // 2. InvalidQual in earlier batch + VcfIo parse error in later batch -> InvalidQual wins.
    let mut qual_before_io = Vec::from(&header[..]);
    let p1 = append_valid_pad(&mut qual_before_io, 1);
    qual_before_io
        .extend_from_slice(format!("chr1\t{p1}\t.\tA\tG\tInf\tPASS\t.\tGT\t0/1\t1/1\n").as_bytes());
    let _p2 = append_valid_pad(&mut qual_before_io, p1 + 1);
    qual_before_io.extend_from_slice(b"chr1\t0\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\t1/1\n");

    let exp_qi = filter_vcf(
        &qual_before_io[..],
        &mut Vec::new(),
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(
        exp_qi,
        Error::InvalidQual { ref value, .. } if value == "Inf"
    ));
    for threads in [2usize, 4, 8] {
        let act = filter_vcf(
            &qual_before_io[..],
            &mut Vec::new(),
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_qi.to_string());
    }

    // 3. VcfIo parse error in earlier batch + InvalidQual in later batch -> VcfIo error wins.
    let mut io_before_qual = Vec::from(&header[..]);
    let _p1 = append_valid_pad(&mut io_before_qual, 1);
    io_before_qual.extend_from_slice(b"chr1\t0\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\t1/1\n");
    io_before_qual.extend_from_slice(b"chr1\t999999\t.\tA\tG\t-9\tPASS\t.\tGT\t0/1\t1/1\n");

    let exp_iq = filter_vcf(
        &io_before_qual[..],
        &mut Vec::new(),
        &cfg,
        &Limits::default().with_threads(1),
    )
    .unwrap_err();
    assert!(matches!(exp_iq, Error::VcfIo(_)));
    for threads in [2usize, 4, 8] {
        let act = filter_vcf(
            &io_before_qual[..],
            &mut Vec::new(),
            &cfg,
            &Limits::default().with_threads(threads),
        )
        .unwrap_err();
        assert_eq!(act.to_string(), exp_iq.to_string());
    }
}

#[test]
fn somatic_format_vaf_and_alt_reads_filtering_exact_and_stream_parallel_parity() {
    // Mutect2 / Strelka2 / ClairS style somatic VCF with QUAL=. and paired NORMAL/TUMOR columns.
    // Sample 0 = NORMAL, Sample 1 = TUMOR.
    let somatic_vcf = b"##fileformat=VCFv4.2\n\
##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n\
##FORMAT=<ID=AD,Number=R,Type=Integer,Description=\"Allelic depths\">\n\
##FORMAT=<ID=AF,Number=A,Type=Float,Description=\"Allele fractions\">\n\
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tNORMAL\tTUMOR\n\
chr7\t55259515\tegfr_l858r\tT\tG\t.\tPASS\t.\tGT:AD:AF\t0/0:200,0:0.0\t0/1:190,10:5e-2\n\
chr7\t55259520\tjust_below\tT\tG\t.\tPASS\t.\tGT:AD:AF\t0/0:200,0:0.0\t0/1:191,9:0.049999999999999999\n\
chr12\t25398284\tkras_ad_only\tC\tA\t.\tPASS\t.\tGT:AD\t0/0:180,0\t0/1:170,30\n\
chr17\t7577120\ttp53_low_alt\tC\tT\t.\tPASS\t.\tGT:AD:AF\t0/0:100,0:0.0\t0/1:36,4:0.10\n\
chr17\t7577121\tgermline_high\tG\tA\t.\tPASS\t.\tGT:AD:AF\t0/1:100,100:0.50\t0/1:40,160:0.80\n\
chr17\t7577122\tmissing_fmt\tA\tG\t.\tPASS\t.\tGT\t0/0\t0/1\n\
chr17\t7577123\tmultiallelic\tA\tC,G\t.\tPASS\t.\tGT:AD:AF\t0/0:200,0,0:0.0,0.0\t0/1:160,4,36:0.02,0.18\n";

    let cfg = parse_config(
        br#"{
            "passOnly": true,
            "biallelicOnly": false,
            "variantType": "snp",
            "minQual": 0,
            "missingQualPolicy": "keep",
            "chrom": "",
            "sampleIndex": 1,
            "minVaf": "0.05",
            "maxVaf": "0.50",
            "minAltReads": 5,
            "missingFormatPolicy": "drop"
        }"#,
    )
    .unwrap();

    let mut out_1t = Vec::new();
    let rep_1t = filter_vcf(&somatic_vcf[..], &mut out_1t, &cfg, &Limits::default()).unwrap();
    assert_eq!(rep_1t.records_read, 7);
    assert_eq!(rep_1t.records_kept, 3);
    assert_eq!(rep_1t.records_dropped, 4);

    let kept_ids: Vec<&str> = std::str::from_utf8(&out_1t)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split('\t').nth(2).unwrap())
        .collect();
    // Keeps:
    // - egfr_l858r (AF=5e-2 == 0.05 exact, AD alt=10 >= 5)
    // - kras_ad_only (no AF -> AD fallback 30/200 = 0.15 in [0.05, 0.50], AD alt=30 >= 5)
    // - multiallelic (max AF=0.18 in [0.05, 0.50], max AD alt=36 >= 5)
    // Drops:
    // - just_below (0.049999999999999999 < 0.05 exact)
    // - tp53_low_alt (AD alt=4 < 5)
    // - germline_high (AF=0.80 > 0.50)
    // - missing_fmt (missingFormatPolicy == drop)
    assert_eq!(kept_ids, vec!["egfr_l858r", "kras_ad_only", "multiallelic"]);

    // Verify 1T == 4T parallel parity and VcfFilterStream 13-byte chunk parity.
    let mut out_4t = Vec::new();
    let rep_4t = filter_vcf(
        &somatic_vcf[..],
        &mut out_4t,
        &cfg,
        &Limits::default().with_threads(4),
    )
    .unwrap();
    assert_eq!(rep_4t, rep_1t);
    assert_eq!(out_4t, out_1t);

    let mut stream = VcfFilterStream::new(cfg.clone(), &Limits::default()).unwrap();
    let mut out_stream = Vec::new();
    for chunk in somatic_vcf.chunks(13) {
        stream.push(chunk, &mut out_stream).unwrap();
    }
    let rep_stream = stream.finish(&mut out_stream).unwrap();
    assert_eq!(rep_stream, rep_1t);
    assert_eq!(out_stream, out_1t);

    // missingFormatPolicy = keep preserves missing_fmt record.
    let keep_missing_cfg = Config {
        missing_format_policy: MissingFormatPolicy::Keep,
        ..cfg.clone()
    };
    let mut out_keep = Vec::new();
    let rep_keep = filter_vcf(
        &somatic_vcf[..],
        &mut out_keep,
        &keep_missing_cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(rep_keep.records_kept, 4);

    // Fail-closed MissingSample on sites-only VCF (emits 0 header bytes).
    let sites_only_vcf = b"##fileformat=VCFv4.2\n\
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
chr1\t10\t.\tA\tG\t50\tPASS\t.\n";
    let mut sites_out = Vec::new();
    let err_missing = filter_vcf(
        &sites_only_vcf[..],
        &mut sites_out,
        &cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err_missing,
        Error::MissingSample {
            sample_index: 1,
            sample_count: 0
        }
    ));
    assert!(sites_out.is_empty());

    // Stream MissingSample also emits 0 bytes on sites-only VCF.
    let mut s_stream = VcfFilterStream::new(cfg.clone(), &Limits::default()).unwrap();
    let mut s_out = Vec::new();
    let s_err = s_stream.push(sites_only_vcf, &mut s_out).unwrap_err();
    assert!(matches!(s_err, Error::MissingSample { .. }));
    assert!(s_out.is_empty());

    // Fail-closed PHI-safe InvalidFormatValue on malformed AF.
    let bad_af = b"##fileformat=VCFv4.2\n\
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tTUMOR\n\
chr1\t10\t.\tA\tG\t.\tPASS\t.\tGT:AF\t0/1:-0.25\n";
    let bad_cfg = Config {
        min_vaf: "0.05".to_string(),
        ..Config::default()
    };
    let err_af =
        filter_vcf(&bad_af[..], &mut Vec::new(), &bad_cfg, &Limits::default()).unwrap_err();
    assert!(matches!(
        err_af,
        Error::InvalidFormatValue {
            line: 3,
            record: 0,
            field: "AF"
        }
    ));
    assert!(!err_af.to_string().contains("-0.25"));

    // Invalid config validation (minVaf > maxVaf, > 1, negative).
    for bad in [
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":"","minVaf":"0.60","maxVaf":"0.40"}"#.as_slice(),
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":"","minVaf":"1.01"}"#.as_slice(),
        br#"{"passOnly":false,"biallelicOnly":false,"variantType":"all","minQual":0,"missingQualPolicy":"keep","chrom":"","minVaf":"-0.1"}"#.as_slice(),
    ] {
        assert!(matches!(parse_config(bad), Err(Error::InvalidConfig(_))));
    }
}

#[test]
fn invalid_qual_display_redacts_raw_token() {
    let vcf = b"##fileformat=VCFv4.2\n\
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
chr1\t10\t.\tA\tG\tPATIENT_MRN_999\tPASS\t.\n";
    let err = filter_vcf(
        &vcf[..],
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidQual {
            line: 3,
            record: 0,
            ..
        }
    ));
    let msg = err.to_string();
    assert!(
        !msg.contains("PATIENT_MRN_999"),
        "InvalidQual Display leaked token: {msg}"
    );
}
