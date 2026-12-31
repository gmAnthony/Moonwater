//! Conformance and edge-case integration tests for `moonwater-bam-allele-counts` v0.1.0.
//!
//! Portable across native targets and `wasm32-wasip1`.

#![forbid(unsafe_code)]

use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;
use moonwater_bam_allele_counts::{
    compute_allele_counts, parse_config, ChromMismatchPolicy, Config, Error, Limits, NonSnpPolicy,
    BGZF_EOF_BLOCK,
};

const SAMPLE_BAM: &[u8] = include_bytes!("../fixtures/sample.bam");
const SITES_VCF: &[u8] = include_bytes!("../fixtures/sites.vcf");
const SITES_WITH_INDELS_VCF: &[u8] = include_bytes!("../fixtures/sites-with-indels.vcf");
const SITES_CHROM_MISMATCH_VCF: &[u8] = include_bytes!("../fixtures/sites-chrom-mismatch.vcf");
const HEADER_ONLY_VCF: &[u8] = include_bytes!("../fixtures/header-only.vcf");
const EXPECTED_DEFAULT: &str = include_str!("../fixtures/expected-default.json");
const EXPECTED_MIN_BASEQ20: &str = include_str!("../fixtures/expected-min-baseq20.json");
const EXPECTED_SKIP_NON_SNP: &str = include_str!("../fixtures/expected-skip-non-snp.json");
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

fn nibble_for_base(b: u8) -> u8 {
    match b {
        b'=' => 0,
        b'A' => 1,
        b'C' => 2,
        b'M' => 3,
        b'G' => 4,
        b'R' => 5,
        b'S' => 6,
        b'V' => 7,
        b'T' => 8,
        b'W' => 9,
        b'Y' => 10,
        b'H' => 11,
        b'K' => 12,
        b'D' => 13,
        b'B' => 14,
        b'N' => 15,
        other => panic!("unexpected IUPAC base byte {other}"),
    }
}

struct TestRecord<'a> {
    ref_id: i32,
    pos: i32,
    mapq: u8,
    flag: u16,
    cigar: &'a [u32],
    seq: &'a [u8],
    qual: &'a [u8],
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
        assert_eq!(rec.seq.len(), rec.qual.len());
        let mut qname = format!("r{idx}").into_bytes();
        qname.push(0);
        let l_seq = rec.seq.len();
        let mut seq_packed = vec![0u8; l_seq.div_ceil(2)];
        for (i, &b) in rec.seq.iter().enumerate() {
            let nib = nibble_for_base(b);
            if (i & 1) == 0 {
                seq_packed[i >> 1] |= nib << 4;
            } else {
                seq_packed[i >> 1] |= nib;
            }
        }
        let mut body = Vec::new();
        body.extend_from_slice(&rec.ref_id.to_le_bytes());
        body.extend_from_slice(&rec.pos.to_le_bytes());
        body.push(qname.len() as u8);
        body.push(rec.mapq);
        body.extend_from_slice(&4680u16.to_le_bytes());
        body.extend_from_slice(&(rec.cigar.len() as u16).to_le_bytes());
        body.extend_from_slice(&rec.flag.to_le_bytes());
        body.extend_from_slice(&(l_seq as u32).to_le_bytes());
        body.extend_from_slice(&(-1i32).to_le_bytes());
        body.extend_from_slice(&(-1i32).to_le_bytes());
        body.extend_from_slice(&0i32.to_le_bytes());
        body.extend_from_slice(&qname);
        for &w in rec.cigar {
            body.extend_from_slice(&w.to_le_bytes());
        }
        body.extend_from_slice(&seq_packed);
        body.extend_from_slice(rec.qual);
        body.extend_from_slice(rec.aux);
        raw.extend_from_slice(&(body.len() as u32).to_le_bytes());
        raw.extend_from_slice(&body);
    }
    gzip_raw(&raw, with_bgzf_eof)
}

#[test]
fn fixtures_match_canonical_goldens_exactly() {
    let def = compute_allele_counts(
        SAMPLE_BAM,
        SITES_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .expect("default fixture");
    assert_eq!(
        String::from_utf8(def.to_canonical_json_line()).unwrap(),
        EXPECTED_DEFAULT
    );

    let bq20 = compute_allele_counts(
        SAMPLE_BAM,
        SITES_VCF,
        &Config {
            min_baseq: 20,
            ..Config::default()
        },
        &Limits::default(),
    )
    .expect("minBaseq=20 fixture");
    assert_eq!(
        String::from_utf8(bq20.to_canonical_json_line()).unwrap(),
        EXPECTED_MIN_BASEQ20
    );

    let skip = compute_allele_counts(
        SAMPLE_BAM,
        SITES_WITH_INDELS_VCF,
        &Config {
            non_snp_policy: NonSnpPolicy::Skip,
            ..Config::default()
        },
        &Limits::default(),
    )
    .expect("skip non-snp fixture");
    assert_eq!(
        String::from_utf8(skip.to_canonical_json_line()).unwrap(),
        EXPECTED_SKIP_NON_SNP
    );

    let empty = compute_allele_counts(
        SAMPLE_BAM,
        HEADER_ONLY_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .expect("header-only vcf fixture");
    assert_eq!(
        String::from_utf8(empty.to_canonical_json_line()).unwrap(),
        EXPECTED_EMPTY
    );
}

#[test]
fn min_mapq_excludes_below_threshold_and_unavailable_255_sentinel() {
    let bam = encode_bam(
        &[("chr1", 200)],
        &[
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 60,
                flag: 0x0,
                cigar: &[5 << 4],
                seq: b"AAAAA",
                qual: &[30; 5],
                aux: b"",
            },
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 19,
                flag: 0x0,
                cigar: &[5 << 4],
                seq: b"GGGGG",
                qual: &[30; 5],
                aux: b"",
            },
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 255, // SAMv1 unavailable MAPQ sentinel
                flag: 0x0,
                cigar: &[5 << 4],
                seq: b"CCCCC",
                qual: &[30; 5],
                aux: b"",
            },
        ],
        true,
    );
    let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t12\t.\tA\tG\t50\tPASS\t.\n";

    // minMapq == 0 includes all three reads (including MAPQ=255)
    let m0 = compute_allele_counts(
        bam.as_slice(),
        vcf.as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(m0.sites[0].depth, 3);
    assert_eq!(m0.sites[0].a, 1);
    assert_eq!(m0.sites[0].g, 1);
    assert_eq!(m0.sites[0].c, 1);

    // minMapq == 20 excludes mapq=19 AND mapq=255
    let m20 = compute_allele_counts(
        bam.as_slice(),
        vcf.as_slice(),
        &Config {
            min_mapq: 20,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(m20.sites[0].depth, 1);
    assert_eq!(m20.sites[0].a, 1);
    assert_eq!(m20.sites[0].g, 0);
    assert_eq!(m20.sites[0].c, 0);
}

#[test]
fn min_baseq_excludes_low_and_0xff_missing_qual_while_counting_deletions() {
    let bam = encode_bam(
        &[("chr1", 200)],
        &[
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 60,
                flag: 0x0,
                cigar: &[5 << 4],
                seq: b"AAAAA",
                qual: &[30, 30, 30, 30, 30],
                aux: b"",
            },
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 60,
                flag: 0x0,
                cigar: &[5 << 4],
                seq: b"GGGGG",
                qual: &[30, 19, 30, 30, 30], // pos0=11 has baseq=19
                aux: b"",
            },
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 60,
                flag: 0x0,
                cigar: &[5 << 4],
                seq: b"TTTTT",
                qual: &[0xFF; 5], // missing quality sentinel
                aux: b"",
            },
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 60,
                flag: 0x0,
                cigar: &[(1 << 4), (2 << 4) | 2, (2 << 4)], // 1M2D2M -> D covers pos0=11,12
                seq: b"CCC",
                qual: &[5, 5, 5], // low baseQ on flanking bases; D still counts!
                aux: b"",
            },
            TestRecord {
                ref_id: 0,
                pos: 10,
                mapq: 60,
                flag: 0x0,
                cigar: &[(1 << 4), (2 << 4) | 2, (2 << 4)], // empty l_seq == 0 (`*`) with D
                seq: b"",
                qual: &[],
                aux: b"",
            },
        ],
        true,
    );
    let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                chr1\t11\t.\tA\tG\t50\tPASS\t.\n\
                chr1\t12\t.\tA\tG\t50\tPASS\t.\n";

    // Default (minBaseq=0):
    // pos0=10 (chr1:11): A(r0), G(r1), T(r2, 0xFF), C(r3), none(r4 empty seq) -> depth=4
    // pos0=11 (chr1:12): A(r0), G(r1, q19), T(r2, 0xFF), del(r3), del(r4 empty seq) -> depth=5, del=2
    let def = compute_allele_counts(
        bam.as_slice(),
        vcf.as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(def.sites[0].depth, 4);
    assert_eq!(def.sites[0].a, 1);
    assert_eq!(def.sites[0].g, 1);
    assert_eq!(def.sites[0].t, 1);
    assert_eq!(def.sites[0].c, 1);
    assert_eq!(def.sites[1].depth, 5);
    assert_eq!(def.sites[1].del, 2);

    // minBaseq=20:
    // pos0=10: A(r0, q30), G(r1, q30); T(r2, 0xFF) excluded, C(r3, q5) excluded, r4 empty -> depth=2
    // pos0=11: A(r0, q30), del(r3), del(r4); G(r1, q19) excluded, T(r2, 0xFF) excluded -> depth=3, a=1, del=2
    let bq20 = compute_allele_counts(
        bam.as_slice(),
        vcf.as_slice(),
        &Config {
            min_baseq: 20,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(bq20.sites[0].depth, 2);
    assert_eq!(bq20.sites[0].a, 1);
    assert_eq!(bq20.sites[0].g, 1);
    assert_eq!(bq20.sites[1].depth, 3);
    assert_eq!(bq20.sites[1].a, 1);
    assert_eq!(bq20.sites[1].g, 0);
    assert_eq!(bq20.sites[1].t, 0);
    assert_eq!(bq20.sites[1].del, 2);
}

#[test]
fn cg_long_cigar_match_ref_equals_iupac_n_and_duplicate_sites() {
    // Sentinel CIGAR: 10S12N; real CG:B,I = [2S, 3M, 1I, 2D, 2M, 2N, 2=]
    // Consumes query: 2(S) + 3(M) + 1(I) + 2(M) + 2(=) = 10 bases.
    // Reference positions starting at pos0=10:
    //   2S: q 0..2 skipped
    //   3M: ref 10->q2('='), 11->q3('R' IUPAC->n), 12->q4('G')
    //   1I: q5 skipped
    //   2D: ref 13..15 -> del
    //   2M: ref 15->q6('T'), 16->q7('C')
    //   2N: ref 17..19 -> skipped (intron)
    //   2=: ref 19->q8('='), 20->q9('A')
    let cg_words: [u32; 7] = [
        (2 << 4) | 4, // 2S
        (3 << 4),     // 3M
        (1 << 4) | 1, // 1I
        (2 << 4) | 2, // 2D
        (2 << 4),     // 2M
        (2 << 4) | 3, // 2N
        (2 << 4) | 7, // 2=
    ];
    let mut aux = Vec::new();
    aux.extend_from_slice(b"CGBI");
    aux.extend_from_slice(&(cg_words.len() as u32).to_le_bytes());
    for w in cg_words {
        aux.extend_from_slice(&w.to_le_bytes());
    }
    let sentinel = [(10 << 4) | 4, (11 << 4) | 3];
    let bam = encode_bam(
        &[("chr1", 100)],
        &[TestRecord {
            ref_id: 0,
            pos: 10,
            mapq: 60,
            flag: 0x0,
            cigar: &sentinel,
            seq: b"AA=RGATCA=", // Wait: q8='A', q9='=' -> let's check exact indices below
            qual: &[30; 10],
            aux: &aux,
        }],
        true,
    );
    // Exact query indices:
    // q0='A'(S), q1='A'(S), q2='='(ref10), q3='R'(ref11), q4='G'(ref12),
    // q5='A'(I), q6='T'(ref15), q7='C'(ref16), q8='A'(ref19), q9='='(ref20).
    // Include duplicate sites at chr1:11 (pos0=10) with different REF/ALT to confirm
    // order preservation and independent `=` resolution!
    let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                chr1\t11\t.\tC\tT\t50\tPASS\t.\n\
                chr1\t11\t.\tG\tA\t50\tPASS\t.\n\
                chr1\t12\t.\tA\tG\t50\tPASS\t.\n\
                chr1\t14\t.\tA\tT\t50\tPASS\t.\n\
                chr1\t18\t.\tA\tC\t50\tPASS\t.\n\
                chr1\t21\t.\tT\tC\t50\tPASS\t.\n";

    let res = compute_allele_counts(
        bam.as_slice(),
        vcf.as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(res.site_count, 6);
    // Site 0: chr1:11 (pos0=10) REF=C, seq='=' -> c=1, refCount=1
    assert_eq!(res.sites[0].c, 1);
    assert_eq!(res.sites[0].ref_count, 1);
    assert_eq!(res.sites[0].alt_fraction.as_deref(), Some("0.000000"));
    // Site 1: duplicate chr1:11 (pos0=10) REF=G, seq='=' -> g=1, refCount=1
    assert_eq!(res.sites[1].g, 1);
    assert_eq!(res.sites[1].ref_count, 1);
    // Site 2: chr1:12 (pos0=11) seq='R' (IUPAC ambiguity) -> n=1, otherCount=1, altFraction=null
    assert_eq!(res.sites[2].n, 1);
    assert_eq!(res.sites[2].other_count, 1);
    assert_eq!(res.sites[2].alt_fraction, None);
    // Site 3: chr1:14 (pos0=13) inside 2D -> del=1, depth=1
    assert_eq!(res.sites[3].del, 1);
    assert_eq!(res.sites[3].depth, 1);
    // Site 4: chr1:18 (pos0=17) inside 2N intron -> depth=0
    assert_eq!(res.sites[4].depth, 0);
    // Site 5: chr1:21 (pos0=20) REF=T, q9='=' -> t=1, refCount=1
    assert_eq!(res.sites[5].t, 1);
    assert_eq!(res.sites[5].ref_count, 1);
}

#[test]
fn non_snp_policy_and_chrom_mismatch_guardrail_and_limits() {
    // 1. nonSnpPolicy=reject (default) fails closed with non_snp_site (exit 2)
    let ns = compute_allele_counts(
        SAMPLE_BAM,
        SITES_WITH_INDELS_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(ns.exit_code(), 2);
    assert_eq!(ns.kind_name(), "non_snp_site");
    assert_eq!(ns.port(), Some("sites"));
    assert_eq!(ns.line(), Some(4));
    assert_eq!(ns.record_index(), Some(1));

    // 2. chromMismatchPolicy=reject (default) fails closed with chrom_naming_mismatch (exit 2)
    let mm = compute_allele_counts(
        SAMPLE_BAM,
        SITES_CHROM_MISMATCH_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(mm.exit_code(), 2);
    assert_eq!(mm.kind_name(), "chrom_naming_mismatch");
    assert!(matches!(
        mm,
        Error::ChromNamingMismatch {
            ref bam_chrom,
            ref site_chrom
        } if bam_chrom == "chr1" && site_chrom == "1"
    ));

    // 3. chromMismatchPolicy=ignore succeeds with 0 depth
    let ign = compute_allele_counts(
        SAMPLE_BAM,
        SITES_CHROM_MISMATCH_VCF,
        &Config {
            chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(ign.site_count, 2);
    assert_eq!(ign.covered_site_count, 0);
    assert_eq!(ign.total_evaluated_depth, 0);

    // 4. requireBgzfEof=true rejects BAM missing trailing 28-byte EOF block
    let no_eof_bam = encode_bam(&[("chr1", 100)], &[], false);
    let eof_err = compute_allele_counts(
        no_eof_bam.as_slice(),
        HEADER_ONLY_VCF,
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(eof_err.exit_code(), 2);
    assert_eq!(eof_err.kind_name(), "missing_bgzf_eof");

    // 5. Compressed VCF rejected with compressed_input (exit 2)
    let gz_vcf = gzip_raw(SITES_VCF, false);
    let gz_err = compute_allele_counts(
        SAMPLE_BAM,
        gz_vcf.as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(gz_err.exit_code(), 2);
    assert_eq!(gz_err.kind_name(), "compressed_input");
    assert_eq!(gz_err.port(), Some("sites"));

    // 6. Execution limits: decompressed_too_large and too_many_records (exit 4)
    let lim_bam = compute_allele_counts(
        SAMPLE_BAM,
        SITES_VCF,
        &Config::default(),
        &Limits::new(32, 1024 * 1024, 50_000_000),
    )
    .unwrap_err();
    assert_eq!(lim_bam.exit_code(), 4);
    assert_eq!(lim_bam.kind_name(), "decompressed_too_large");

    let lim_vcf = compute_allele_counts(
        SAMPLE_BAM,
        SITES_VCF,
        &Config::default(),
        &Limits::new(4 * 1024 * 1024, 1024 * 1024, 2),
    )
    .unwrap_err();
    assert_eq!(lim_vcf.exit_code(), 4);
    assert_eq!(lim_vcf.kind_name(), "too_many_records");

    // 7. Invalid config rejected with exit 3
    assert_eq!(
        parse_config(br#"{"minBaseq":94}"#).unwrap_err().exit_code(),
        3
    );
}

#[test]
fn push_stream_one_byte_parity_and_early_sites_limit_poison() {
    use moonwater_bam_allele_counts::BamAlleleCountsStream;

    let expected = compute_allele_counts(
        SAMPLE_BAM,
        SITES_VCF,
        &Config::default(),
        &Limits::default(),
    )
    .unwrap()
    .to_canonical_json();
    let mut s = BamAlleleCountsStream::new(Config::default(), Limits::default()).unwrap();
    for c in SITES_VCF.chunks(1) {
        s.push_sites(c).unwrap();
    }
    s.end_sites().unwrap();
    for c in SAMPLE_BAM.chunks(1) {
        s.push_alignments(c).unwrap();
    }
    s.end_alignments().unwrap();
    assert_eq!(s.finish().unwrap().to_canonical_json(), expected);

    // Early TooManyRecords failure during push_sites BEFORE end_sites, plus sticky poison.
    let lim = Limits::new(4 * 1024 * 1024, 1024 * 1024, 1);
    let mut s2 = BamAlleleCountsStream::new(Config::default(), lim).unwrap();
    let err = s2.push_sites(SITES_VCF).unwrap_err();
    assert_eq!(err.kind_name(), "too_many_records");
    assert_eq!(err.exit_code(), 4);
    assert_eq!(s2.push_sites(b"").unwrap_err().exit_code(), 3);
    assert_eq!(s2.end_sites().unwrap_err().exit_code(), 3);

    // Early LineTooLong failure during push_sites BEFORE end_sites.
    let lim_line = Limits::new(4 * 1024 * 1024, 16, 100);
    let mut s3 = BamAlleleCountsStream::new(Config::default(), lim_line).unwrap();
    let err_line = s3.push_sites(SITES_VCF).unwrap_err();
    assert_eq!(err_line.kind_name(), "line_too_long");
    assert_eq!(err_line.exit_code(), 4);
}
