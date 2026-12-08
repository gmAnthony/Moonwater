use std::io::BufReader;

use moonwater_vcf_filter::{
    exact_qual_ge, filter_vcf, keep_record, parse_config, Config, Error, InvalidQualError, Limits,
    MissingQualPolicy, VariantType,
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
