use std::io::BufReader;

use moonwater_vcf_normalize::{
    normalize_chrom, normalize_vcf, parse_config, ChromMismatchPolicy, Config, Error, Limits,
    RefMismatchPolicy,
};

const REF_FA: &[u8] = include_bytes!("../fixtures/reference.fa");
const VARIANTS_VCF: &[u8] = include_bytes!("../fixtures/variants.vcf");
const EXPECTED_NORM: &[u8] = include_bytes!("../fixtures/expected-normalized.vcf");
const VARIANTS_REF_MISMATCH: &[u8] = include_bytes!("../fixtures/variants-ref-mismatch.vcf");
const EXPECTED_SKIP: &[u8] = include_bytes!("../fixtures/expected-ref-mismatch-skip.vcf");
const VARIANTS_CHROM_MISMATCH: &[u8] = include_bytes!("../fixtures/variants-chrom-mismatch.vcf");
const VARIANTS_OOB: &[u8] = include_bytes!("../fixtures/variants-oob.vcf");

#[test]
fn normalizes_standard_fixture_byte_for_byte_and_is_idempotent() {
    let mut out = Vec::new();
    let report = normalize_vcf(
        VARIANTS_VCF,
        REF_FA,
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .expect("standard normalization succeeds");
    assert_eq!(out, EXPECTED_NORM);
    assert_eq!(report.reference_contigs, 2);
    assert_eq!(report.records_read, 12);
    assert_eq!(report.records_emitted, 12);
    assert_eq!(report.records_normalized, 8);
    assert_eq!(report.records_skipped, 0);

    // Idempotency: normalizing an already-normalized VCF is a byte-for-byte no-op.
    let mut out2 = Vec::new();
    let report2 = normalize_vcf(
        out.as_slice(),
        REF_FA,
        &mut out2,
        &Config::default(),
        &Limits::default(),
    )
    .expect("second pass succeeds");
    assert_eq!(out2, out);
    assert_eq!(report2.records_normalized, 0);
}

#[test]
fn ref_mismatch_reject_is_phi_safe_and_skip_matches_bcftools_cx() {
    let mut out_rej = Vec::new();
    let err = normalize_vcf(
        VARIANTS_REF_MISMATCH,
        REF_FA,
        &mut out_rej,
        &Config::new(RefMismatchPolicy::Reject, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .expect_err("REF mismatch must fail under reject");
    match &err {
        Error::RefMismatch {
            chrom,
            pos,
            ref_len,
            first_mismatch_offset,
            line,
            record,
        } => {
            assert_eq!(chrom, "chr1");
            assert_eq!(*pos, 6);
            assert_eq!(*ref_len, 1);
            assert_eq!(*first_mismatch_offset, 0);
            assert_eq!(*line, 7);
            assert_eq!(*record, 1);
        }
        other => panic!("expected RefMismatch, got {other:?}"),
    }

    // Verify long mismatched REF sequences are never echoed in error text (PHI-safe).
    let long_vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                     chr1\t1\t.\tAAAAACGTACTTTT\tA\t50\tPASS\t.\n";
    let mut long_out = Vec::new();
    let long_err = normalize_vcf(
        long_vcf.as_slice(),
        REF_FA,
        &mut long_out,
        &Config::default(),
        &Limits::default(),
    )
    .expect_err("long REF mismatch must fail");
    let msg = long_err.to_string();
    assert!(!msg.contains("AAAAACGTACTTTT"), "must not echo raw allele");
    assert!(msg.contains("REF length 14"));
    assert!(msg.contains("offset 10"));
    assert!(long_out.is_empty(), "record-0 REF mismatch leaks 0 bytes");

    // Skip policy drops mismatched record cleanly.
    let mut out_skip = Vec::new();
    let report = normalize_vcf(
        VARIANTS_REF_MISMATCH,
        REF_FA,
        &mut out_skip,
        &Config::new(RefMismatchPolicy::Skip, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .expect("skip mode succeeds");
    assert_eq!(out_skip, EXPECTED_SKIP);
    assert_eq!(report.records_read, 3);
    assert_eq!(report.records_emitted, 2);
    assert_eq!(report.records_normalized, 2);
    assert_eq!(report.records_skipped, 1);
}

#[test]
fn chrom_naming_mismatch_guardrail_leaks_zero_bytes_and_ignore_returns_unknown_chrom() {
    let mut out = Vec::new();
    let err = normalize_vcf(
        VARIANTS_CHROM_MISMATCH,
        REF_FA,
        &mut out,
        &Config::new(RefMismatchPolicy::Reject, ChromMismatchPolicy::Reject),
        &Limits::default(),
    )
    .expect_err("chr1 vs 1 must fail closed");
    assert!(out.is_empty(), "0 bytes written on chrom_naming_mismatch");
    match err {
        Error::ChromNamingMismatch {
            vcf_chrom,
            reference_chrom,
        } => {
            assert_eq!(vcf_chrom, "1");
            assert_eq!(reference_chrom, "chr1");
        }
        other => panic!("expected ChromNamingMismatch, got {other:?}"),
    }

    // Mitochondrial alias MT vs chrM also caught.
    let ref_m = b">chrM\nACGTACGT\n";
    let vcf_mt = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                   MT\t2\t.\tC\tG\t50\tPASS\t.\n";
    let mut out_m = Vec::new();
    let err_m = normalize_vcf(
        vcf_mt.as_slice(),
        ref_m.as_slice(),
        &mut out_m,
        &Config::default(),
        &Limits::default(),
    )
    .expect_err("MT vs chrM must fail");
    assert!(out_m.is_empty());
    assert!(matches!(err_m, Error::ChromNamingMismatch { .. }));

    // With chromMismatchPolicy=ignore, unknown contig fails as UnknownChrom (not ChromNamingMismatch).
    let mut out_ign = Vec::new();
    let err_ign = normalize_vcf(
        VARIANTS_CHROM_MISMATCH,
        REF_FA,
        &mut out_ign,
        &Config::new(RefMismatchPolicy::Reject, ChromMismatchPolicy::Ignore),
        &Limits::default(),
    )
    .expect_err("unknown contig must still fail under ignore");
    assert!(out_ign.is_empty());
    assert!(matches!(err_ign, Error::UnknownChrom { .. }));
}

#[test]
fn rejects_oob_empty_reference_duplicate_chrom_invalid_chrom_and_limits() {
    // Out of bounds
    let mut out = Vec::new();
    let err = normalize_vcf(
        VARIANTS_OOB,
        REF_FA,
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .expect_err("OOB must fail");
    assert!(out.is_empty());
    assert!(matches!(err, Error::CoordinateOutOfBounds { .. }));

    // Empty reference
    let err = normalize_vcf(
        VARIANTS_VCF,
        b"".as_slice(),
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .expect_err("empty reference must fail");
    assert!(matches!(err, Error::EmptyReference));

    // Duplicate contig name
    let dup_fa = b">chr1 first\nACGT\n>chr1 second\nTGCA\n";
    let err = normalize_vcf(
        VARIANTS_VCF,
        dup_fa.as_slice(),
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .expect_err("duplicate contig must fail");
    assert!(matches!(err, Error::DuplicateChrom { record: 1, .. }));

    // Empty / whitespace-leading contig name
    let bad_fa = b"> chr1\nACGT\n";
    let err = normalize_vcf(
        VARIANTS_VCF,
        bad_fa.as_slice(),
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .expect_err("empty contig token must fail");
    assert!(matches!(err, Error::InvalidRefChrom { record: 0 }));

    // max_reference_bytes limit
    let err = normalize_vcf(
        VARIANTS_VCF,
        REF_FA,
        &mut Vec::new(),
        &Config::default(),
        &Limits::new(1024 * 1024, 1024 * 1024, 20, 1000),
    )
    .expect_err("max_reference_bytes exceeded");
    assert!(err.is_limit());
    assert!(matches!(err, Error::ReferenceTooLarge { limit: 20 }));

    // max_records on reference
    let err = normalize_vcf(
        VARIANTS_VCF,
        REF_FA,
        &mut Vec::new(),
        &Config::default(),
        &Limits::new(1024 * 1024, 1024 * 1024, 1024 * 1024, 1),
    )
    .expect_err("max_records on reference exceeded");
    assert!(err.is_limit());
    assert!(matches!(err, Error::TooManyReferenceContigs { limit: 1 }));
}

#[test]
fn pos1_boundary_all_identical_monomorphic_dot_and_header_only_edges() {
    let ref_fa = b">chr1\nAAAAACGT\n";
    let vcf = b"##fileformat=VCFv4.2\n\
                #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                chr1\t1\tins1\tAA\tAAA\t50\tPASS\t.\n\
                chr1\t1\tmnp1\tAAA\tGAA\t50\tPASS\t.\n\
                chr1\t1\tleft1\tA\tTA\t50\tPASS\t.\n\
                chr1\t2\tleft2\tA\tTA\t50\tPASS\t.\n\
                chr1\t1\tlefttrim\tAAA\tAGA\t50\tPASS\t.\n\
                chr1\t3\tident\tAAA\tAAA\t50\tPASS\t.\n\
                chr1\t3\tdot\tAA\t.\t50\tPASS\t.\n";
    let mut out = Vec::new();
    normalize_vcf(
        vcf.as_slice(),
        ref_fa.as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .expect("edge cases succeed");
    let expected = b"##fileformat=VCFv4.2\n\
                     #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                     chr1\t1\tins1\tA\tAA\t50\tPASS\t.\n\
                     chr1\t1\tmnp1\tA\tG\t50\tPASS\t.\n\
                     chr1\t1\tleft1\tA\tTA\t50\tPASS\t.\n\
                     chr1\t1\tleft2\tA\tAT\t50\tPASS\t.\n\
                     chr1\t2\tlefttrim\tA\tG\t50\tPASS\t.\n\
                     chr1\t3\tident\tAAA\tAAA\t50\tPASS\t.\n\
                     chr1\t3\tdot\tAA\t.\t50\tPASS\t.\n";
    assert_eq!(
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(expected)
    );

    // Header-only VCF emits header cleanly.
    let hdr_only = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
    let mut hdr_out = Vec::new();
    let rep = normalize_vcf(
        hdr_only.as_slice(),
        ref_fa.as_slice(),
        &mut hdr_out,
        &Config::default(),
        &Limits::default(),
    )
    .expect("header-only succeeds");
    assert_eq!(hdr_out, hdr_only);
    assert_eq!(rep.records_read, 0);
    assert_eq!(rep.records_emitted, 0);
}

#[test]
fn chunk_invariance_crlf_and_fasta_wrapping_invariance() {
    // 1-byte BufReader + CRLF on both VCF and FASTA + different FASTA wrap width (5 bp)
    let crlf_vcf: Vec<u8> = VARIANTS_VCF
        .iter()
        .flat_map(|&b| {
            if b == b'\n' {
                vec![b'\r', b'\n']
            } else {
                vec![b]
            }
        })
        .collect();
    let wrapped_fa = b">chr1 wrapped 5bp\r\nAAAAA\r\nCGTAC\r\nGTAAA\r\nACCCC\r\nTTGGC\r\nCAATT\r\n\
                       >chr2 wrapped 3bp\r\nGGG\r\nGGT\r\nTTA\r\nAAC\r\nCCG\r\n";

    let mut out = Vec::new();
    normalize_vcf(
        BufReader::with_capacity(1, crlf_vcf.as_slice()),
        BufReader::with_capacity(1, wrapped_fa.as_slice()),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .expect("chunk/CRLF/wrap invariance succeeds");
    assert_eq!(out, EXPECTED_NORM);
}

#[test]
fn haplotype_equivalence_and_parsimony_on_randomized_repeats() {
    // Simple deterministic LCG (no external rand crate)
    let mut seed: u64 = 0x5EED_CAFE_1234_5678;
    let mut next_u64 = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };
    let bases = *b"ACGT";

    // Build a repeat-rich 200-bp contig (homopolymers + dinucleotide/trinucleotide tandem repeats).
    let mut contig = Vec::with_capacity(200);
    while contig.len() < 200 {
        let motif_len = ((next_u64() % 3) + 1) as usize;
        let repeats = ((next_u64() % 6) + 2) as usize;
        let mut motif = Vec::with_capacity(motif_len);
        for _ in 0..motif_len {
            motif.push(bases[(next_u64() % 4) as usize]);
        }
        for _ in 0..repeats {
            for &b in &motif {
                if contig.len() < 200 {
                    contig.push(b);
                }
            }
        }
    }

    let mut fa = Vec::from(b">chrR\n".as_slice());
    fa.extend_from_slice(&contig);
    fa.push(b'\n');

    let mut vcf =
        String::from("##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n");
    let mut originals: Vec<(usize, Vec<u8>, Vec<Vec<u8>>)> = Vec::new();

    for i in 0..300 {
        let pos0 = (next_u64() as usize) % (contig.len() - 12);
        let ref_len = ((next_u64() % 8) + 1) as usize;
        let ref_allele = contig[pos0..pos0 + ref_len].to_vec();
        let n_alts = ((next_u64() % 3) + 1) as usize;
        let mut alts = Vec::with_capacity(n_alts);
        for _ in 0..n_alts {
            let alt_len = ((next_u64() % 9) + 1) as usize;
            let mut alt = Vec::with_capacity(alt_len);
            // Bias toward copying/deleting/inserting local repeat bases to trigger deep left-shifts!
            if next_u64() % 2 == 0 {
                let take = alt_len.min(ref_allele.len());
                alt.extend_from_slice(&ref_allele[..take]);
                while alt.len() < alt_len {
                    alt.push(ref_allele[(next_u64() as usize) % ref_allele.len()]);
                }
            } else {
                for _ in 0..alt_len {
                    alt.push(bases[(next_u64() % 4) as usize]);
                }
            }
            alts.push(alt);
        }
        let alt_str = alts
            .iter()
            .map(|a| std::str::from_utf8(a).unwrap())
            .collect::<Vec<_>>()
            .join(",");
        vcf.push_str(&format!(
            "chrR\t{}\tv{i}\t{}\t{alt_str}\t50\tPASS\t.\n",
            pos0 + 1,
            std::str::from_utf8(&ref_allele).unwrap()
        ));
        originals.push((pos0, ref_allele, alts));
    }

    let mut out = Vec::new();
    normalize_vcf(
        vcf.as_bytes(),
        fa.as_slice(),
        &mut out,
        &Config::default(),
        &Limits::default(),
    )
    .expect("randomized normalization succeeds");

    // 1. Idempotency check
    let mut out2 = Vec::new();
    normalize_vcf(
        out.as_slice(),
        fa.as_slice(),
        &mut out2,
        &Config::default(),
        &Limits::default(),
    )
    .expect("idempotent second pass");
    assert_eq!(out, out2);

    // 2. Exact haplotype equivalence AND Tan et al. parsimony/left-alignment invariants!
    let data_lines: Vec<&str> = std::str::from_utf8(&out)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .collect();
    assert_eq!(data_lines.len(), originals.len());

    for (line, (orig_pos0, orig_ref, orig_alts)) in data_lines.iter().zip(originals.iter()) {
        let cols: Vec<&str> = line.split('\t').collect();
        let norm_pos0 = cols[1].parse::<usize>().unwrap() - 1;
        let norm_ref = cols[3].as_bytes();
        let norm_alts: Vec<&[u8]> = cols[4].split(',').map(str::as_bytes).collect();

        // Reference slice still matches!
        assert_eq!(&contig[norm_pos0..norm_pos0 + norm_ref.len()], norm_ref);

        // Every ALT allele produces the EXACT same mutated haplotype!
        for (orig_alt, norm_alt) in orig_alts.iter().zip(norm_alts.iter()) {
            let mut hap_orig = Vec::new();
            hap_orig.extend_from_slice(&contig[..*orig_pos0]);
            hap_orig.extend_from_slice(orig_alt);
            hap_orig.extend_from_slice(&contig[*orig_pos0 + orig_ref.len()..]);

            let mut hap_norm = Vec::new();
            hap_norm.extend_from_slice(&contig[..norm_pos0]);
            hap_norm.extend_from_slice(norm_alt);
            hap_norm.extend_from_slice(&contig[norm_pos0 + norm_ref.len()..]);

            assert_eq!(hap_orig, hap_norm, "haplotype mismatch for line {line}");
        }

        // Parsimony & left-alignment postconditions (when not all alleles identical):
        let all_identical = orig_alts.iter().all(|a| a == orig_ref);
        if !all_identical {
            let mut all: Vec<&[u8]> = vec![norm_ref];
            all.extend_from_slice(&norm_alts);
            let min_len = all.iter().map(|a| a.len()).min().unwrap();
            let same_last = all.iter().all(|a| a.last() == all[0].last());
            let same_first = all.iter().all(|a| a.first() == all[0].first());
            // Cannot share same rightmost base unless at POS == 1 with min_len == 1.
            if same_last {
                assert!(
                    norm_pos0 == 0 && min_len == 1,
                    "not left-aligned/right-trimmed: {line}"
                );
            }
            // Cannot share same leftmost base with min_len >= 2.
            assert!(!(min_len >= 2 && same_first), "not left-trimmed: {line}");
        }
    }
}

#[test]
fn config_parser_and_normalize_chrom_validation() {
    assert_eq!(
        parse_config(br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#).unwrap(),
        Config::new(RefMismatchPolicy::Reject, ChromMismatchPolicy::Reject)
    );
    assert_eq!(
        parse_config(br#"{"refMismatchPolicy":"skip","chromMismatchPolicy":"ignore"}"#).unwrap(),
        Config::new(RefMismatchPolicy::Skip, ChromMismatchPolicy::Ignore)
    );
    assert!(parse_config(br#"{"refMismatchPolicy":"reject"}"#).is_err());
    assert!(parse_config(br#"{"chromMismatchPolicy":"reject"}"#).is_err());
    assert!(
        parse_config(br#"{"refMismatchPolicy":"warn","chromMismatchPolicy":"reject"}"#).is_err()
    );
    assert!(parse_config(
        br#"{"refMismatchPolicy":"reject","chromMismatchPolicy":"reject","extra":"x"}"#
    )
    .is_err());
    assert!(parse_config(
        br#"{"refMismatchPolicy":"reject","refMismatchPolicy":"skip","chromMismatchPolicy":"reject"}"#
    )
    .is_err());

    assert_eq!(normalize_chrom("chr1"), "1");
    assert_eq!(normalize_chrom("CHR1"), "1");
    assert_eq!(normalize_chrom("chrM"), "m");
    assert_eq!(normalize_chrom("MT"), "m");
    assert_eq!(normalize_chrom("chrMT"), "m");
}

#[test]
fn fai_indexed_matches_full_reference_across_window_boundaries() {
    use moonwater_seqio::FaiIndex;
    use moonwater_vcf_normalize::normalize_vcf_indexed;
    use std::io::Cursor;

    // 1. Standard fixtures with wrapped FASTA (uniform lines)
    let fai = FaiIndex::build(Cursor::new(REF_FA)).expect("build fai");
    let mut fai_bytes = Vec::new();
    fai.write(&mut fai_bytes).unwrap();

    for cfg in [
        Config::new(RefMismatchPolicy::Reject, ChromMismatchPolicy::Reject),
        Config::new(RefMismatchPolicy::Skip, ChromMismatchPolicy::Reject),
    ] {
        let mut full_out = Vec::new();
        let full_rep = normalize_vcf(
            VARIANTS_VCF,
            REF_FA,
            &mut full_out,
            &cfg,
            &Limits::default(),
        )
        .expect("full normalize");

        let mut idx_out = Vec::new();
        let idx_rep = normalize_vcf_indexed(
            VARIANTS_VCF,
            Cursor::new(REF_FA),
            Cursor::new(&fai_bytes),
            &mut idx_out,
            &cfg,
            &Limits::default(),
        )
        .expect("indexed normalize");

        assert_eq!(idx_out, full_out);
        assert_eq!(idx_rep, full_rep);
    }

    // 2. Pathological >70 KiB homopolymer repeat crossing the 64 KiB cache window leftward!
    let mut long_fa = Vec::from(b">chrLong\n".as_slice());
    let mut seq = Vec::with_capacity(80_005);
    seq.push(b'C');
    seq.extend(std::iter::repeat_n(b'A', 75_000));
    seq.extend_from_slice(b"GTAC");
    for chunk in seq.chunks(60) {
        long_fa.extend_from_slice(chunk);
        long_fa.push(b'\n');
    }
    let long_fai = FaiIndex::build(Cursor::new(&long_fa)).expect("build long fai");
    let mut long_fai_bytes = Vec::new();
    long_fai.write(&mut long_fai_bytes).unwrap();

    // Deletion at the far right end of the 75,000-bp poly-A tract must shift all the way to POS=1!
    let long_vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchrLong\t74999\tlong_del\tAAA\tA\t90\tPASS\t.\n";
    let mut full_long = Vec::new();
    let full_long_rep = normalize_vcf(
        long_vcf.as_slice(),
        long_fa.as_slice(),
        &mut full_long,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    let mut idx_long = Vec::new();
    let idx_long_rep = normalize_vcf_indexed(
        long_vcf.as_slice(),
        Cursor::new(&long_fa),
        Cursor::new(&long_fai_bytes),
        &mut idx_long,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(idx_long, full_long);
    assert_eq!(idx_long_rep, full_long_rep);
    assert!(std::str::from_utf8(&idx_long)
        .unwrap()
        .contains("chrLong\t1\tlong_del\tCAA\tC\t90\tPASS\t.\n"));

    // 3. Guardrail parity (ChromNamingMismatch)
    let err = normalize_vcf_indexed(
        VARIANTS_CHROM_MISMATCH,
        Cursor::new(REF_FA),
        Cursor::new(&fai_bytes),
        &mut Vec::new(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::ChromNamingMismatch { .. }));
}
