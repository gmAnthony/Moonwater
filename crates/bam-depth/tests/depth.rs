//! Conformance and edge-case integration tests for `moonwater-bam-depth` v0.1.0.
//!
//! Portable across native targets and `wasm32-wasip1`.

#![forbid(unsafe_code)]

use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;
use moonwater_bam_depth::{
    compute_depth, parse_config, ChromMismatchPolicy, Config, Error, Limits, BGZF_EOF_BLOCK,
};

const SAMPLE_BAM: &[u8] = include_bytes!("../fixtures/sample.bam");
const TARGETS_BED: &[u8] = include_bytes!("../fixtures/targets.bed");
const TARGETS_NO_CHR_BED: &[u8] = include_bytes!("../fixtures/targets-no-chr.bed");
const EMPTY_BED: &[u8] = include_bytes!("../fixtures/empty.bed");
const EXPECTED_DEFAULT: &str = include_str!("../fixtures/expected-default.json");
const EXPECTED_WITH_DELETIONS: &str = include_str!("../fixtures/expected-with-deletions.json");
const EXPECTED_EMPTY: &str = include_str!("../fixtures/expected-empty.json");

fn gzip_raw(raw: &[u8], with_bgzf_eof: bool) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).unwrap();
    let mut out = enc.finish().unwrap();
    if with_bgzf_eof {
        out.extend_from_slice(&BGZF_EOF_BLOCK);
    }
    out
}

struct TestRecord<'a> {
    ref_id: i32,
    pos: i32,
    mapq: u8,
    flag: u16,
    cigar: &'a [u32],
    l_seq: usize,
    aux: &'a [u8],
}

fn encode_bam(refs: &[(&str, u32)], records: &[TestRecord<'_>], with_bgzf_eof: bool) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"BAM\x01");
    let sam_hdr = b"@HD\tVN:1.6\tSO:coordinate\n";
    raw.extend_from_slice(&(sam_hdr.len() as u32).to_le_bytes());
    raw.extend_from_slice(sam_hdr);
    raw.extend_from_slice(&(refs.len() as u32).to_le_bytes());
    for &(name, len) in refs {
        let mut nb = name.as_bytes().to_vec();
        nb.push(0);
        raw.extend_from_slice(&(nb.len() as u32).to_le_bytes());
        raw.extend_from_slice(&nb);
        raw.extend_from_slice(&len.to_le_bytes());
    }
    for (idx, rec) in records.iter().enumerate() {
        let mut qname = format!("r{idx}").into_bytes();
        qname.push(0);
        let seq_bytes = rec.l_seq.div_ceil(2);
        let mut body = Vec::new();
        body.extend_from_slice(&rec.ref_id.to_le_bytes());
        body.extend_from_slice(&rec.pos.to_le_bytes());
        body.push(qname.len() as u8);
        body.push(rec.mapq);
        body.extend_from_slice(&4680u16.to_le_bytes());
        body.extend_from_slice(&(rec.cigar.len() as u16).to_le_bytes());
        body.extend_from_slice(&rec.flag.to_le_bytes());
        body.extend_from_slice(&(rec.l_seq as u32).to_le_bytes());
        body.extend_from_slice(&(-1i32).to_le_bytes());
        body.extend_from_slice(&(-1i32).to_le_bytes());
        body.extend_from_slice(&0i32.to_le_bytes());
        body.extend_from_slice(&qname);
        for &w in rec.cigar {
            body.extend_from_slice(&w.to_le_bytes());
        }
        body.resize(body.len() + seq_bytes + rec.l_seq, 0);
        body.extend_from_slice(rec.aux);
        raw.extend_from_slice(&(body.len() as u32).to_le_bytes());
        raw.extend_from_slice(&body);
    }
    gzip_raw(&raw, with_bgzf_eof)
}

#[test]
fn fixtures_match_canonical_goldens_exactly() {
    let def = compute_depth(
        SAMPLE_BAM,
        TARGETS_BED,
        &Config::default(),
        &Limits::default(),
    )
    .expect("default fixture");
    assert_eq!(
        String::from_utf8(def.to_canonical_json_line()).unwrap(),
        EXPECTED_DEFAULT
    );

    let del_cfg = Config {
        count_deletions: true,
        ..Config::default()
    };
    let with_del = compute_depth(SAMPLE_BAM, TARGETS_BED, &del_cfg, &Limits::default())
        .expect("with deletions fixture");
    assert_eq!(
        String::from_utf8(with_del.to_canonical_json_line()).unwrap(),
        EXPECTED_WITH_DELETIONS
    );

    let empty = compute_depth(
        SAMPLE_BAM,
        EMPTY_BED,
        &Config::default(),
        &Limits::default(),
    )
    .expect("empty bed fixture");
    assert_eq!(
        String::from_utf8(empty.to_canonical_json_line()).unwrap(),
        EXPECTED_EMPTY
    );
}

#[test]
fn min_mapq_excludes_below_threshold_and_unavailable_255() {
    let cfg = Config {
        min_mapq: 20,
        ..Config::default()
    };
    let res = compute_depth(SAMPLE_BAM, TARGETS_BED, &cfg, &Limits::default()).unwrap();
    // On BRCA1_ex1 [100,110):
    // - r5_low_mapq (mapq=5, 10bp) excluded (-10)
    // - r6_mapq255 (mapq=255, 4bp) excluded (-4)
    // Default totalBaseDepth was 40 -> now 40 - 14 = 26.
    assert_eq!(res.targets[0].name.as_deref(), Some("BRCA1_ex1"));
    assert_eq!(res.targets[0].total_base_depth, 26);
    assert_eq!(res.targets[0].min_depth, 1); // pos 104: only r1_full
    assert_eq!(res.targets[0].max_depth, 3); // pos 100..103: r1,r2,r3; pos 106..110: r1,r2,r4
}

#[test]
fn primary_only_false_includes_secondary_qcfail_dup_supp_but_never_unmapped() {
    let cfg = Config {
        primary_only: false,
        ..Config::default()
    };
    let res = compute_depth(SAMPLE_BAM, TARGETS_BED, &cfg, &Limits::default()).unwrap();
    // 4 non-primary reads (secondary 0x100, qcfail 0x200, dup 0x400, supp 0x800) each add 10bp across [100,110) = +40.
    // r11_unmapped (0x4) is STILL excluded!
    assert_eq!(res.targets[0].total_base_depth, 80);
    assert_eq!(res.targets[0].min_depth, 7);
    assert_eq!(res.targets[0].max_depth, 9);
}

#[test]
fn chrom_mismatch_guardrail_rejects_by_default_and_allows_ignore() {
    let err = compute_depth(
        SAMPLE_BAM,
        TARGETS_NO_CHR_BED,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "chrom_naming_mismatch");
    assert!(matches!(
        err,
        Error::ChromNamingMismatch {
            ref bam_chrom,
            ref target_chrom
        } if bam_chrom == "chr1" && target_chrom == "1"
    ));

    let ignore_cfg = Config {
        chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
        ..Config::default()
    };
    let ok = compute_depth(
        SAMPLE_BAM,
        TARGETS_NO_CHR_BED,
        &ignore_cfg,
        &Limits::default(),
    )
    .expect("ignore policy succeeds");
    assert_eq!(ok.target_count, 2);
    assert_eq!(ok.total_target_bases, 16);
    assert_eq!(ok.total_base_depth, 0);
    assert_eq!(ok.mean_depth.as_deref(), Some("0.000000"));
}

#[test]
fn cg_long_cigar_and_overlapping_targets_work_exactly() {
    // Sentinel CIGAR: 10S12N; real CG:B,I = [5M, 2D, 5M]
    let cg_words: [u32; 3] = [(5 << 4), (2 << 4) | 2, (5 << 4)];
    let mut aux = Vec::new();
    aux.extend_from_slice(b"CGBI");
    aux.extend_from_slice(&(cg_words.len() as u32).to_le_bytes());
    for w in cg_words {
        aux.extend_from_slice(&w.to_le_bytes());
    }
    let sentinel = [(10 << 4) | 4, (12 << 4) | 3];
    let bam = encode_bam(
        &[("chr1", 100)],
        &[TestRecord {
            ref_id: 0,
            pos: 10,
            mapq: 60,
            flag: 0x0,
            cigar: &sentinel,
            l_seq: 10,
            aux: &aux,
        }],
        true,
    );

    // Two overlapping BED targets: [10, 20) and [14, 24)
    let bed = b"chr1\t10\t20\tt1\nchr1\t14\t24\tt2\n";
    let res = compute_depth(
        bam.as_slice(),
        bed.as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    // Read covers [10, 15) and [17, 22) (deletion at [15, 17))
    // t1 [10, 20): covered at 10..15 (5bp) + 17..20 (3bp) = 8bp
    // t2 [14, 24): covered at 14..15 (1bp) + 17..22 (5bp) = 6bp
    assert_eq!(res.targets[0].total_base_depth, 8);
    assert_eq!(res.targets[1].total_base_depth, 6);
    assert_eq!(res.total_target_bases, 20);
    assert_eq!(res.total_base_depth, 14);
    assert_eq!(res.mean_depth.as_deref(), Some("0.700000"));

    // With countDeletions = true: read covers [10, 22) continuously -> t1=10, t2=8
    let del_res = compute_depth(
        bam.as_slice(),
        bed.as_slice(),
        &Config {
            count_deletions: true,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(del_res.targets[0].total_base_depth, 10);
    assert_eq!(del_res.targets[1].total_base_depth, 8);
}

#[test]
fn enforces_require_bgzf_eof_and_execution_limits_and_utf8_name_validation() {
    // 1. Missing BGZF EOF rejected when requireBgzfEof = true
    let no_eof = encode_bam(&[("chr1", 100)], &[], false);
    let ok = compute_depth(
        no_eof.as_slice(),
        b"chr1\t0\t10\n".as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert!(!ok.bgzf_eof_present);

    let err = compute_depth(
        no_eof.as_slice(),
        b"chr1\t0\t10\n".as_slice(),
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "missing_bgzf_eof");

    // 2. max_total_target_bases limit returns exit 4 (target_bases_too_large)
    let lim = Limits::new(1024 * 1024, 15, 1024 * 1024, 1000);
    let err = compute_depth(SAMPLE_BAM, TARGETS_BED, &Config::default(), &lim).unwrap_err();
    assert_eq!(err.exit_code(), 4);
    assert_eq!(err.kind_name(), "target_bases_too_large");

    // 3. max_decompressed_bytes limit returns exit 4 (decompressed_too_large)
    let bomb_lim = Limits::new(32, 1024, 1024 * 1024, 1000);
    let err = compute_depth(SAMPLE_BAM, TARGETS_BED, &Config::default(), &bomb_lim).unwrap_err();
    assert_eq!(err.exit_code(), 4);
    assert_eq!(err.kind_name(), "decompressed_too_large");

    // 4. Non-UTF-8 BED column 4 name fails closed with exit 2 (invalid_target_name) without echoing raw bytes
    let bad_bed: &[u8] = b"chr1\t0\t10\t\xff\xfeSECRET\n";
    let err =
        compute_depth(SAMPLE_BAM, bad_bed, &Config::default(), &Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_target_name");
    assert_eq!(err.line(), Some(1));
    assert_eq!(err.record_index(), Some(0));
    assert!(!err.to_string().contains("SECRET"));

    // 5. Invalid config via parse_config
    assert_eq!(
        parse_config(br#"{"depthThresholds":[10,1]}"#)
            .unwrap_err()
            .exit_code(),
        3
    );
}

#[test]
fn push_stream_one_byte_parity_and_early_targets_limit_poison() {
    use moonwater_bam_depth::BamDepthStream;

    let expected = compute_depth(
        SAMPLE_BAM,
        TARGETS_BED,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap()
    .to_canonical_json_line();
    let mut s = BamDepthStream::new(Config::default(), Limits::default()).unwrap();
    for c in TARGETS_BED.chunks(1) {
        s.push_targets(c).unwrap();
    }
    s.end_targets().unwrap();
    for c in SAMPLE_BAM.chunks(1) {
        s.push_alignments(c).unwrap();
    }
    s.end_alignments().unwrap();
    assert_eq!(s.finish().unwrap().to_canonical_json_line(), expected);

    // Early TargetBasesTooLarge failure during push_targets BEFORE end_targets, plus sticky poison.
    let lim = Limits::new(1024 * 1024, 15, 1024 * 1024, 1000);
    let mut s2 = BamDepthStream::new(Config::default(), lim).unwrap();
    let err = s2.push_targets(TARGETS_BED).unwrap_err();
    assert_eq!(err.kind_name(), "target_bases_too_large");
    assert_eq!(err.exit_code(), 4);
    assert_eq!(s2.push_targets(b"").unwrap_err().exit_code(), 3);
    assert_eq!(s2.end_targets().unwrap_err().exit_code(), 3);

    // Early TooManyRecords failure during push_targets BEFORE end_targets.
    let lim_rec = Limits::new(1024 * 1024, 1024 * 1024, 1024 * 1024, 1);
    let mut s3 = BamDepthStream::new(Config::default(), lim_rec).unwrap();
    let err_rec = s3.push_targets(b"chr1\t0\t5\nchr1\t10\t15\n").unwrap_err();
    assert_eq!(err_rec.kind_name(), "too_many_records");
    assert_eq!(err_rec.exit_code(), 4);
}
