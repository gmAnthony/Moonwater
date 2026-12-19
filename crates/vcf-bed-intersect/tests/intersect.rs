use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Cursor};

use moonwater_vcf_bed_intersect::{
    intersect_vcf_bed, normalize_chrom, parse_config, ChromMismatchPolicy, Config, Error, Limits,
    Mode,
};

const PANEL_BED: &[u8] = include_bytes!("../fixtures/panel.bed");
const VARIANTS_VCF: &[u8] = include_bytes!("../fixtures/variants.vcf");
const EXPECTED_KEEP_VCF: &[u8] = include_bytes!("../fixtures/expected-keep.vcf");
const EXPECTED_EXCLUDE_VCF: &[u8] = include_bytes!("../fixtures/expected-exclude.vcf");
const MISMATCH_BED: &[u8] = include_bytes!("../fixtures/mismatch-no-chr.bed");
const EMPTY_BED: &[u8] = include_bytes!("../fixtures/empty.bed");
const EXPECTED_EMPTY_KEEP_VCF: &[u8] = include_bytes!("../fixtures/expected-empty-keep.vcf");
const INVALID_POS_VCF: &[u8] = include_bytes!("../fixtures/invalid-pos.vcf");

#[test]
fn fixtures_match_keep_and_exclude_goldens_and_conserve_records() {
    let mut keep_out = Vec::new();
    let keep_report = intersect_vcf_bed(
        VARIANTS_VCF,
        PANEL_BED,
        &mut keep_out,
        &Config::new(Mode::Keep, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(keep_out, EXPECTED_KEEP_VCF);
    assert_eq!(keep_report.bed_records, 6);
    assert_eq!(keep_report.vcf_records_read, 9);
    assert_eq!(keep_report.vcf_records_kept, 5);
    assert_eq!(keep_report.vcf_records_dropped, 4);

    let mut excl_out = Vec::new();
    let excl_report = intersect_vcf_bed(
        VARIANTS_VCF,
        PANEL_BED,
        &mut excl_out,
        &Config::new(Mode::Exclude, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(excl_out, EXPECTED_EXCLUDE_VCF);
    assert_eq!(excl_report.bed_records, 6);
    assert_eq!(excl_report.vcf_records_read, 9);
    assert_eq!(excl_report.vcf_records_kept, 4);
    assert_eq!(excl_report.vcf_records_dropped, 5);
    assert_eq!(
        keep_report.vcf_records_kept + excl_report.vcf_records_kept,
        keep_report.vcf_records_read
    );
}

#[test]
fn multi_bp_ref_deletion_boundary_and_book_ended_non_overlap() {
    // 3-bp deletion at POS=10 (REF="ATG", ALT="A") spans [9, 12), which overlaps BED [11, 20)
    // because max(9, 11) = 11 < min(12, 20) = 12.
    // A 1-bp SNP at POS=10 (REF="A") spans [9, 10), which is strictly left of [11, 20).
    // A 1-bp SNP at POS=11 (REF="T") spans [10, 11), which is book-ended with [11, 20) (no overlap).
    // A 1-bp SNP at POS=21 (REF="G") spans [20, 21), which is book-ended with [11, 20) (no overlap).
    let bed = b"chr1\t11\t20\n";
    let vcf = b"##fileformat=VCFv4.2\n\
                #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                chr1\t10\tdel3\tATG\tA\t90\tPASS\t.\n\
                chr1\t10\tsnp_left\tA\tG\t90\tPASS\t.\n\
                chr1\t11\tsnp_bookend_left\tT\tC\t90\tPASS\t.\n\
                chr1\t20\tsnp_last_in\tC\tG\t90\tPASS\t.\n\
                chr1\t21\tsnp_bookend_right\tG\tT\t90\tPASS\t.\n";
    let mut out = Vec::new();
    let report = intersect_vcf_bed(
        vcf.as_slice(),
        bed.as_slice(),
        &mut out,
        &Config::new(Mode::Keep, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(report.vcf_records_kept, 2);
    assert_eq!(
        out,
        b"##fileformat=VCFv4.2\n\
          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
          chr1\t10\tdel3\tATG\tA\t90\tPASS\t.\n\
          chr1\t20\tsnp_last_in\tC\tG\t90\tPASS\t.\n"
    );
}

#[test]
fn normalize_chrom_handles_chr_prefix_case_and_mitochondrial_aliases() {
    assert_eq!(normalize_chrom("chr1"), "1");
    assert_eq!(normalize_chrom("1"), "1");
    assert_eq!(normalize_chrom("CHR1"), "1");
    assert_eq!(normalize_chrom("chrX"), "x");
    assert_eq!(normalize_chrom("X"), "x");
    assert_eq!(normalize_chrom("chrM"), "m");
    assert_eq!(normalize_chrom("M"), "m");
    assert_eq!(normalize_chrom("MT"), "m");
    assert_eq!(normalize_chrom("chrMT"), "m");
    assert_eq!(normalize_chrom("mt"), "m");
    // Length-3 "chr" is NOT stripped to empty string.
    assert_eq!(normalize_chrom("chr"), "chr");
}

#[test]
fn chrom_mismatch_reject_catches_chr_prefix_and_mito_with_zero_output_bytes_in_both_modes() {
    // Both Keep and Exclude modes MUST fail with ChromNamingMismatch and write 0 bytes.
    for mode in [Mode::Keep, Mode::Exclude] {
        let mut out = Vec::new();
        let err = intersect_vcf_bed(
            VARIANTS_VCF,
            MISMATCH_BED,
            &mut out,
            &Config::new(mode, ChromMismatchPolicy::Reject),
            &Limits::default(),
        )
        .unwrap_err();
        assert!(
            out.is_empty(),
            "expected 0 output bytes on ChromNamingMismatch in mode {:?}",
            mode
        );
        match err {
            Error::ChromNamingMismatch {
                vcf_chrom,
                bed_chrom,
            } => {
                // Lexicographically smallest mismatch pair across (chr1,1), (chr2,2), (chrM,MT).
                assert_eq!(vcf_chrom, "chr1");
                assert_eq!(bed_chrom, "1");
            }
            other => panic!("expected ChromNamingMismatch, got {other:?}"),
        }
    }

    // Specific chrM vs MT mismatch alone.
    let vcf_mt = b"##fileformat=VCFv4.2\n\
                   #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                   chrM\t105\t.\tT\tC\t50\tPASS\t.\n";
    let bed_mt = b"MT\t100\t120\n";
    for mode in [Mode::Keep, Mode::Exclude] {
        let mut out = Vec::new();
        let err = intersect_vcf_bed(
            vcf_mt.as_slice(),
            bed_mt.as_slice(),
            &mut out,
            &Config::new(mode, ChromMismatchPolicy::Reject),
            &Limits::default(),
        )
        .unwrap_err();
        assert!(out.is_empty());
        match err {
            Error::ChromNamingMismatch {
                vcf_chrom,
                bed_chrom,
            } => {
                assert_eq!(vcf_chrom, "chrM");
                assert_eq!(bed_chrom, "MT");
            }
            other => panic!("expected ChromNamingMismatch for chrM vs MT, got {other:?}"),
        }
    }
}

#[test]
fn chrom_mismatch_ignore_emits_header_only_in_keep_and_all_records_in_exclude() {
    let mut keep_out = Vec::new();
    let keep_rep = intersect_vcf_bed(
        VARIANTS_VCF,
        MISMATCH_BED,
        &mut keep_out,
        &Config::new(Mode::Keep, ChromMismatchPolicy::Ignore),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(keep_out, EXPECTED_EMPTY_KEEP_VCF);
    assert_eq!(keep_rep.vcf_records_kept, 0);
    assert_eq!(keep_rep.vcf_records_dropped, 9);

    let mut excl_out = Vec::new();
    let excl_rep = intersect_vcf_bed(
        VARIANTS_VCF,
        MISMATCH_BED,
        &mut excl_out,
        &Config::new(Mode::Exclude, ChromMismatchPolicy::Ignore),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(excl_out, VARIANTS_VCF);
    assert_eq!(excl_rep.vcf_records_kept, 9);
    assert_eq!(excl_rep.vcf_records_dropped, 0);
}

#[test]
fn disjoint_chromosomes_without_naming_collision_succeed_under_reject() {
    let bed = b"chr2\t10\t20\n";
    let vcf = b"##fileformat=VCFv4.2\n\
                #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                chr1\t15\t.\tA\tG\t50\tPASS\t.\n";
    let mut keep_out = Vec::new();
    intersect_vcf_bed(
        vcf.as_slice(),
        bed.as_slice(),
        &mut keep_out,
        &Config::new(Mode::Keep, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        keep_out,
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
    );

    let mut excl_out = Vec::new();
    intersect_vcf_bed(
        vcf.as_slice(),
        bed.as_slice(),
        &mut excl_out,
        &Config::new(Mode::Exclude, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(excl_out, vcf);
}

#[test]
fn exclude_mode_with_leading_unmatched_chrom_before_exact_match_streams_cleanly() {
    // Record 1 is on chr9 (not in BED), Record 2 is on chr1 (in BED and overlaps),
    // Record 3 is on chr1 (in BED and does not overlap).
    let bed = b"chr1\t10\t20\n";
    let vcf = b"##fileformat=VCFv4.2\n\
                #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                chr9\t5\tr1\tA\tG\t50\tPASS\t.\n\
                chr1\t15\tr2\tC\tT\t50\tPASS\t.\n\
                chr1\t30\tr3\tG\tA\t50\tPASS\t.\n";
    let mut out = Vec::new();
    let rep = intersect_vcf_bed(
        vcf.as_slice(),
        bed.as_slice(),
        &mut out,
        &Config::new(Mode::Exclude, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(rep.vcf_records_kept, 2);
    assert_eq!(rep.vcf_records_dropped, 1);
    assert_eq!(
        out,
        b"##fileformat=VCFv4.2\n\
          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
          chr9\t5\tr1\tA\tG\t50\tPASS\t.\n\
          chr1\t30\tr3\tG\tA\t50\tPASS\t.\n"
    );
}

#[test]
fn empty_bed_and_header_only_vcf_preserve_valid_vcf_header() {
    // Empty BED + non-empty VCF
    let mut out_keep = Vec::new();
    let rep_keep = intersect_vcf_bed(
        VARIANTS_VCF,
        EMPTY_BED,
        &mut out_keep,
        &Config::new(Mode::Keep, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_keep, EXPECTED_EMPTY_KEEP_VCF);
    assert_eq!(rep_keep.bed_records, 0);
    assert_eq!(rep_keep.vcf_records_read, 9);
    assert_eq!(rep_keep.vcf_records_kept, 0);

    let mut out_excl = Vec::new();
    let rep_excl = intersect_vcf_bed(
        VARIANTS_VCF,
        EMPTY_BED,
        &mut out_excl,
        &Config::new(Mode::Exclude, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_excl, VARIANTS_VCF);
    assert_eq!(rep_excl.vcf_records_kept, 9);

    // Header-only VCF + mismatched BED must NOT trigger ChromNamingMismatch (vcf_records == 0)
    let mut out_hdr = Vec::new();
    let rep_hdr = intersect_vcf_bed(
        EXPECTED_EMPTY_KEEP_VCF,
        MISMATCH_BED,
        &mut out_hdr,
        &Config::new(Mode::Keep, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_hdr, EXPECTED_EMPTY_KEEP_VCF);
    assert_eq!(rep_hdr.vcf_records_read, 0);
}

#[test]
fn one_byte_bufreader_and_crlf_line_endings_produce_identical_bytes() {
    let vcf_crlf: Vec<u8> = VARIANTS_VCF
        .iter()
        .flat_map(|&b| {
            if b == b'\n' {
                vec![b'\r', b'\n']
            } else {
                vec![b]
            }
        })
        .collect();
    let bed_crlf: Vec<u8> = PANEL_BED
        .iter()
        .flat_map(|&b| {
            if b == b'\n' {
                vec![b'\r', b'\n']
            } else {
                vec![b]
            }
        })
        .collect();

    for (mode, expected) in [
        (Mode::Keep, EXPECTED_KEEP_VCF),
        (Mode::Exclude, EXPECTED_EXCLUDE_VCF),
    ] {
        let mut out = Vec::new();
        let rv = BufReader::with_capacity(1, Cursor::new(vcf_crlf.as_slice()));
        let rr = BufReader::with_capacity(1, Cursor::new(bed_crlf.as_slice()));
        intersect_vcf_bed(
            rv,
            rr,
            &mut out,
            &Config::new(mode, ChromMismatchPolicy::Reject),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(out, expected);
    }
}

#[test]
fn rejects_compressed_malformed_overflow_and_limits() {
    // Malformed VCF POS=0
    let mut out = Vec::new();
    let err = intersect_vcf_bed(
        INVALID_POS_VCF,
        PANEL_BED,
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::VcfIo(_)));
    assert!(!err.is_limit());

    // Compressed BED (gzip magic)
    let gzip_magic = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
    let err = intersect_vcf_bed(
        VARIANTS_VCF,
        gzip_magic.as_slice(),
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::BedIo(_)));

    // Compressed VCF (gzip magic)
    let err = intersect_vcf_bed(
        gzip_magic.as_slice(),
        PANEL_BED,
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::VcfIo(_)));

    // VCF REF span overflow: POS = u64::MAX, REF = "AT" -> (u64::MAX - 1) + 2 overflows u64.
    let overflow_vcf = format!(
        "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t{}\t.\tAT\tA\t50\tPASS\t.\n",
        u64::MAX
    );
    let err = intersect_vcf_bed(
        overflow_vcf.as_bytes(),
        PANEL_BED,
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Overflow));
    assert!(err.is_limit());

    // Record limit exceeded on BED
    let err = intersect_vcf_bed(
        VARIANTS_VCF,
        PANEL_BED,
        &mut Vec::new(),
        &Config::default(),
        &Limits::new(1024 * 1024, 2),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Line length limit exceeded
    let err = intersect_vcf_bed(
        VARIANTS_VCF,
        PANEL_BED,
        &mut Vec::new(),
        &Config::default(),
        &Limits::new(8, 100),
    )
    .unwrap_err();
    assert!(err.is_limit());
}

#[test]
fn config_parser_strictly_validates_keys_types_and_trailing_bytes() {
    assert_eq!(
        parse_config(br#"{"mode":"keep","chromMismatchPolicy":"reject"}"#).unwrap(),
        Config::new(Mode::Keep, ChromMismatchPolicy::Reject)
    );
    assert_eq!(
        parse_config(br#" { "chromMismatchPolicy" : "ignore" , "mode" : "exclude" } "#).unwrap(),
        Config::new(Mode::Exclude, ChromMismatchPolicy::Ignore)
    );

    for bad in [
        b"{}".as_slice(),
        br#"{"mode":"keep"}"#,
        br#"{"chromMismatchPolicy":"reject"}"#,
        br#"{"mode":"bogus","chromMismatchPolicy":"reject"}"#,
        br#"{"mode":"keep","chromMismatchPolicy":"warn"}"#,
        br#"{"mode":"keep","chromMismatchPolicy":"reject","extra":true}"#,
        br#"{"mode":"keep","mode":"keep","chromMismatchPolicy":"reject"}"#,
        br#"{"mode":"keep","chromMismatchPolicy":"reject"} trailing"#,
        br#"[]"#,
        b"\xff\xfe",
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {:?}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn randomized_coordinate_set_oracle_matches_keep_and_exclude_exactly() {
    let mut seed: u64 = 0x517c_c1b7_2722_0a95;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    let chroms = ["chr1", "chr2", "chr10", "chrM"];
    let ref_alleles = ["A", "CG", "ATG", "TTTTA"];

    for _trial in 0..40 {
        // Generate unsorted BED3 intervals.
        let n_bed = (next_u64() % 18) as usize;
        let mut bed_lines = Vec::with_capacity(n_bed);
        let mut bed_coords: HashMap<&str, HashSet<u64>> = HashMap::new();
        for _ in 0..n_bed {
            let chrom = chroms[(next_u64() as usize) % chroms.len()];
            let start = next_u64() % 60;
            let len = 1 + (next_u64() % 12);
            let end = start + len;
            bed_lines.push(format!("{chrom}\t{start}\t{end}\n"));
            let set = bed_coords.entry(chrom).or_default();
            for p in start..end {
                set.insert(p);
            }
        }
        let bed_bytes: Vec<u8> = bed_lines.concat().into_bytes();

        // Generate VCF records with SNPs and multi-bp REF alleles.
        let n_vcf = (next_u64() % 25) as usize;
        let header = "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
        let mut vcf_text = String::from(header);
        let mut exp_keep = String::from(header);
        let mut exp_excl = String::from(header);

        for i in 0..n_vcf {
            let chrom = chroms[(next_u64() as usize) % chroms.len()];
            let pos = 1 + (next_u64() % 70);
            let ref_a = ref_alleles[(next_u64() as usize) % ref_alleles.len()];
            let line = format!("{chrom}\t{pos}\tv{i}\t{ref_a}\tG\t50\tPASS\t.\n");
            vcf_text.push_str(&line);

            let v_start = pos - 1;
            let v_end = v_start + ref_a.len() as u64;
            let overlaps = bed_coords
                .get(chrom)
                .is_some_and(|set| (v_start..v_end).any(|c| set.contains(&c)));
            if overlaps {
                exp_keep.push_str(&line);
            } else {
                exp_excl.push_str(&line);
            }
        }

        let mut keep_out = Vec::new();
        let keep_rep = intersect_vcf_bed(
            vcf_text.as_bytes(),
            bed_bytes.as_slice(),
            &mut keep_out,
            &Config::new(Mode::Keep, ChromMismatchPolicy::Reject),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(keep_out, exp_keep.as_bytes());

        let mut excl_out = Vec::new();
        let excl_rep = intersect_vcf_bed(
            vcf_text.as_bytes(),
            bed_bytes.as_slice(),
            &mut excl_out,
            &Config::new(Mode::Exclude, ChromMismatchPolicy::Reject),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(excl_out, exp_excl.as_bytes());
        assert_eq!(
            keep_rep.vcf_records_kept + excl_rep.vcf_records_kept,
            n_vcf as u64
        );
    }
}

#[test]
fn use_sv_end_expands_symbolic_info_end_and_tests_bnd_mates_opt_in() {
    let bed: &[u8] = b"chr1\t500\t600\texon_target\n\
chr7\t1490\t1510\tfusion_partner\n\
HLA-A:01:01\t200\t250\thla_target\n";
    let vcf: &[u8] = b"##fileformat=VCFv4.2\n\
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
chr1\t100\tdel_spanning\tN\t<DEL>\t.\tPASS\tSVTYPE=DEL;END=550\n\
chr1\t100\tdel_bookend_miss\tN\t<DEL>\t.\tPASS\tSVTYPE=DEL;END=500\n\
chr2\t300\tbnd_mate_hit\tG\tG[chr7:1500[\t.\tPASS\tSVTYPE=BND\n\
chr2\t300\tbnd_colon_contig\tT\t]HLA-A:01:01:220]T\t.\tPASS\tSVTYPE=BND\n\
chr2\t300\tbnd_miss\tC\tC]chr9:900]\t.\tPASS\tSVTYPE=BND\n";

    // Default 1.0.0 behavior (useSvEnd=false): none of these have local REF overlapping BED.
    let default_cfg = parse_config(br#"{"mode":"keep","chromMismatchPolicy":"reject"}"#).unwrap();
    assert!(!default_cfg.use_sv_end);
    let mut default_out = Vec::new();
    let default_rep =
        intersect_vcf_bed(vcf, bed, &mut default_out, &default_cfg, &Limits::default()).unwrap();
    assert_eq!(default_rep.vcf_records_kept, 0);

    // Opt-in useSvEnd=true catches del_spanning (END=550 overlaps [500,600)),
    // keeps bookend END=500 disjoint ([99,500) vs [500,600)), and catches both BND mates.
    let sv_cfg =
        parse_config(br#"{"mode":"keep","chromMismatchPolicy":"reject","useSvEnd":true}"#).unwrap();
    assert!(sv_cfg.use_sv_end);
    let mut sv_out = Vec::new();
    let sv_rep = intersect_vcf_bed(vcf, bed, &mut sv_out, &sv_cfg, &Limits::default()).unwrap();
    assert_eq!(sv_rep.vcf_records_kept, 3);
    let sv_text = String::from_utf8(sv_out.clone()).unwrap();
    assert!(sv_text.contains("del_spanning"));
    assert!(!sv_text.contains("del_bookend_miss"));
    assert!(sv_text.contains("bnd_mate_hit"));
    assert!(sv_text.contains("bnd_colon_contig"));
    assert!(!sv_text.contains("bnd_miss"));

    // Streaming chunk invariance with useSvEnd=true.
    let mut stream =
        moonwater_vcf_bed_intersect::VcfBedIntersectStream::new(sv_cfg, Limits::default());
    let mut streamed_out = Vec::new();
    for chunk in bed.chunks(7) {
        stream.push_regions(chunk).unwrap();
    }
    stream.end_regions().unwrap();
    for chunk in vcf.chunks(7) {
        stream.push_variants(chunk, &mut streamed_out).unwrap();
    }
    stream.end_variants(&mut streamed_out).unwrap();
    let streamed_rep = stream.finish().unwrap();
    assert_eq!(streamed_rep.vcf_records_kept, 3);
    assert_eq!(streamed_out, sv_out);

    // Mismatch guardrail catches UCSC vs Ensembl mismatch even on BND mate contig.
    let mismatch_bed: &[u8] = b"7\t1490\t1510\tfusion_partner\n";
    let bnd_only_vcf: &[u8] = b"##fileformat=VCFv4.2\n\
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
chr2\t300\tbnd_mate\tG\tG[chr7:1500[\t.\tPASS\tSVTYPE=BND\n";
    let err = intersect_vcf_bed(
        bnd_only_vcf,
        mismatch_bed,
        &mut Vec::new(),
        &sv_cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::ChromNamingMismatch { .. }));
}
