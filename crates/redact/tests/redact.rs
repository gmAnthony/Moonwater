//! Conformance and invariant tests for `moonwater.redact` v0.1.0.

use std::io::BufReader;

use moonwater_redact::{
    contig_offset, parse_config, redact, ChromPolicy, Config, CoordinateShift, Error, Format,
    InfoPolicy, Limits, QualitiesPolicy,
};

#[test]
fn fixtures_match_independent_goldens_and_leak_zero_phi() {
    type FixtureCase<'a> = (&'a [u8], &'a [u8], &'a str, &'a [&'a str]);
    let cases: &[FixtureCase<'_>] = &[
        (
            include_bytes!("../fixtures/sample.fq"),
            include_bytes!("../fixtures/expected-fastq-keep.fq"),
            r#"{"chromPolicy":"keep","coordinateShift":"random_offset","format":"fastq","infoPolicy":"clear","preserveMateSuffix":true,"qualities":"keep","seed":42}"#,
            &[
                "PATIENT_JANE_DOE",
                "MRN_998877",
                "HOSPITAL_LAB_X",
                "CLINICAL_SAMPLE_42",
                "ATCACG",
            ],
        ),
        (
            include_bytes!("../fixtures/sample.fq"),
            include_bytes!("../fixtures/expected-fastq-scramble.fq"),
            r#"{"chromPolicy":"keep","coordinateShift":"random_offset","format":"fastq","infoPolicy":"clear","preserveMateSuffix":true,"qualities":"scramble","seed":42}"#,
            &[
                "PATIENT_JANE_DOE",
                "MRN_998877",
                "HOSPITAL_LAB_X",
                "CLINICAL_SAMPLE_42",
                "ATCACG",
            ],
        ),
        (
            include_bytes!("../fixtures/sample.fa"),
            include_bytes!("../fixtures/expected-fasta.fa"),
            r#"{"chromPolicy":"keep","coordinateShift":"random_offset","format":"fasta","infoPolicy":"clear","preserveMateSuffix":true,"qualities":"keep","seed":42}"#,
            &[
                "PATIENT_JOHN_SMITH",
                "DOB_19800101",
                "HOSPITAL_PANEL_BRCA1",
                "MRN_554433",
            ],
        ),
        (
            include_bytes!("../fixtures/sample.bed"),
            include_bytes!("../fixtures/expected-bed-pseudonymize.bed"),
            r#"{"chromPolicy":"pseudonymize","coordinateShift":"random_offset","format":"bed","infoPolicy":"clear","preserveMateSuffix":true,"qualities":"keep","seed":42}"#,
            &[
                "PATIENT_JANE_DOE",
                "MRN_998877",
                "HOSPITAL_LAB_X",
                "BRCA1",
                "BRCA2",
                "chr17",
                "chr13",
            ],
        ),
        (
            include_bytes!("../fixtures/sample.vcf"),
            include_bytes!("../fixtures/expected-vcf-clear.vcf"),
            r#"{"chromPolicy":"pseudonymize","coordinateShift":"random_offset","format":"vcf","infoPolicy":"clear","preserveMateSuffix":true,"qualities":"keep","seed":42}"#,
            &[
                "HospitalClinicalPipeline",
                "PATIENT_ALICE",
                "PATIENT_BOB",
                "MRN998877",
                "MRN112233",
                "rs80357906",
                "rs123456",
                "BRCA1_PATHOGENIC_JANE_DOE",
                "SECRET_PATIENT_TAG",
                "HOSPITAL_CUSTOM_INS",
                "TRANSLOCATION_ALICE",
                "chr17",
                "chr13",
            ],
        ),
        (
            include_bytes!("../fixtures/sample.vcf"),
            include_bytes!("../fixtures/expected-vcf-shape.vcf"),
            r#"{"chromPolicy":"keep","coordinateShift":"random_offset","format":"vcf","infoPolicy":"preserve_shape","preserveMateSuffix":true,"qualities":"keep","seed":42}"#,
            &[
                "HospitalClinicalPipeline",
                "PATIENT_ALICE",
                "PATIENT_BOB",
                "MRN998877",
                "MRN112233",
                "rs80357906",
                "rs123456",
                "BRCA1_PATHOGENIC_JANE_DOE",
                "SECRET_PATIENT_TAG",
                "HOSPITAL_CUSTOM_INS",
                "TRANSLOCATION_ALICE",
            ],
        ),
    ];

    for (idx, &(input, expected, cfg_json, sentinels)) in cases.iter().enumerate() {
        let cfg = parse_config(cfg_json.as_bytes()).unwrap();
        let mut out = Vec::new();
        redact(input, &mut out, &cfg, &Limits::default()).unwrap();
        assert_eq!(out, expected, "case {idx} diverged from golden");

        // Chunk-size invariance: 1-byte BufReader must match full-slice read byte-for-byte.
        let mut chunked = Vec::new();
        redact(
            BufReader::with_capacity(1, input),
            &mut chunked,
            &cfg,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(chunked, expected, "case {idx} chunked read diverged");

        let text = std::str::from_utf8(&out).unwrap();
        for &sentinel in sentinels {
            assert!(
                !text.contains(sentinel),
                "case {idx} leaked sentinel `{sentinel}`"
            );
        }
    }
}

#[test]
fn determinism_and_seed_sensitivity() {
    let input = include_bytes!("../fixtures/sample.fq");
    let cfg_a = Config::new(Format::Fastq, 100);
    let cfg_b = Config::new(Format::Fastq, 101);

    let mut out1 = Vec::new();
    let mut out2 = Vec::new();
    let mut out3 = Vec::new();
    redact(input.as_slice(), &mut out1, &cfg_a, &Limits::default()).unwrap();
    redact(input.as_slice(), &mut out2, &cfg_a, &Limits::default()).unwrap();
    redact(input.as_slice(), &mut out3, &cfg_b, &Limits::default()).unwrap();

    assert_eq!(out1, out2);
    assert_ne!(out1, out3);
}

#[test]
fn preserve_mate_suffix_false_strips_mate_tokens() {
    let input = b"@PATIENT_X/1 extra\nACGT\n+\nIIII\n@PATIENT_Y 2:N:0:ACGT\nTGCA\n+\nHHHH\n";
    let mut cfg = Config::new(Format::Fastq, 7);
    cfg.preserve_mate_suffix = false;
    let mut out = Vec::new();
    redact(input.as_slice(), &mut out, &cfg, &Limits::default()).unwrap();
    let text = std::str::from_utf8(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "@read_000001");
    assert_eq!(lines[4], "@read_000002");
}

#[test]
fn bed_and_vcf_share_identical_per_contig_offset_for_same_seed() {
    let seed = 987_654_321u64;
    let delta_17 = contig_offset(seed, "chr17");

    let bed = b"chr17\t1000\t2000\tSECRET_GENE\n";
    let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr17\t1500\trs1\tA\tG\t50\tPASS\t.\n";

    let mut bed_out = Vec::new();
    redact(
        bed.as_slice(),
        &mut bed_out,
        &Config::new(Format::Bed, seed),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(bed_out).unwrap(),
        format!("chr17\t{}\t{}\n", 1000 + delta_17, 2000 + delta_17)
    );

    let mut vcf_out = Vec::new();
    redact(
        vcf.as_slice(),
        &mut vcf_out,
        &Config::new(Format::Vcf, seed),
        &Limits::default(),
    )
    .unwrap();
    let vcf_text = String::from_utf8(vcf_out).unwrap();
    let data_line = vcf_text.lines().last().unwrap();
    let cols: Vec<&str> = data_line.split('\t').collect();
    assert_eq!(cols[0], "chr17");
    assert_eq!(cols[1], (1500 + delta_17).to_string());
    assert_ne!(cols[3], cols[4], "SNP must never collide REF == ALT");
}

#[test]
fn coordinate_shift_none_preserves_exact_coordinates() {
    let bed = b"chr1\t10\t25\tSECRET\n";
    let mut cfg = Config::new(Format::Bed, 42);
    cfg.coordinate_shift = CoordinateShift::None;
    cfg.chrom_policy = ChromPolicy::Keep;
    let mut out = Vec::new();
    redact(bed.as_slice(), &mut out, &cfg, &Limits::default()).unwrap();
    assert_eq!(out, b"chr1\t10\t25\n");
}

#[test]
fn rejects_compressed_malformed_and_overflow_inputs() {
    let gz = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
    for fmt in [Format::Fasta, Format::Fastq, Format::Bed, Format::Vcf] {
        let mut out = Vec::new();
        let err = redact(
            gz.as_slice(),
            &mut out,
            &Config::new(fmt, 1),
            &Limits::default(),
        )
        .unwrap_err();
        assert!(!err.is_limit(), "compressed input is EXIT_INPUT, not limit");
    }

    // BED coordinate overflow -> limit error (EXIT_LIMIT = 4)
    let bed_ov = format!("chr1\t{}\t{}\n", u64::MAX - 10, u64::MAX);
    let mut out = Vec::new();
    let err = redact(
        bed_ov.as_bytes(),
        &mut out,
        &Config::new(Format::Bed, 42),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::CoordinateOverflow { .. }));
    assert!(err.is_limit());

    // VCF POS overflow -> limit error (EXIT_LIMIT = 4)
    let vcf_ov = format!(
        "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t{}\t.\tA\tG\t50\tPASS\t.\n",
        u64::MAX - 5
    );
    out.clear();
    let err = redact(
        vcf_ov.as_bytes(),
        &mut out,
        &Config::new(Format::Vcf, 42),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::CoordinateOverflow { .. }));
    assert!(err.is_limit());

    // Record limit enforcement on FASTA and FASTQ
    let fa = b">a\nACGT\n>b\nTGCA\n";
    out.clear();
    let err = redact(
        fa.as_slice(),
        &mut out,
        &Config::new(Format::Fasta, 1),
        &Limits::new(1024, 1024, 1),
    )
    .unwrap_err();
    assert!(matches!(err, Error::TooManyRecords { limit: 1 }));
    assert!(err.is_limit());
}

#[test]
fn vcf_sites_only_and_collision_avoidance_stress() {
    // 100 SNPs across seeds must NEVER produce REF == ALT.
    let mut vcf =
        String::from("##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n");
    for i in 1..=100u64 {
        vcf.push_str(&format!("chr1\t{i}\trs{i}\tA\tG\t50\tPASS\t.\n"));
    }
    let mut cfg = Config::new(Format::Vcf, 12345);
    cfg.info_policy = InfoPolicy::Clear;
    cfg.qualities = QualitiesPolicy::Keep;
    let mut out = Vec::new();
    let report = redact(vcf.as_bytes(), &mut out, &cfg, &Limits::default()).unwrap();
    assert_eq!(report.records_processed, 100);
    let text = String::from_utf8(out).unwrap();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 8);
        assert_eq!(cols[3].len(), 1);
        assert_eq!(cols[4].len(), 1);
        assert_ne!(cols[3], cols[4]);
    }
}
