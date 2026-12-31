//! Conformance, SAMv1 §1.7 edge-case, reverse-strand, opposite-strand, CIGAR,
//! CG long-CIGAR, limit, malformed-input, and PHI-safety tests for
//! `moonwater-bam-mod-pileup` (`moonwater.bam-mod-pileup` v0.1.0).

use std::io::{self, Read};

use flate2::write::GzEncoder;
use flate2::Compression;
use moonwater_bam_mod_pileup::{
    parse_config, pileup, pileup_to_writer, CanonicalBase, Config, Limits, BGZF_EOF_BLOCK,
};

const SAMPLE_MODS_BAM: &[u8] = include_bytes!("../fixtures/sample-mods.bam");
const NO_MODS_BAM: &[u8] = include_bytes!("../fixtures/no-mods.bam");
const BAD_MM_BAM: &[u8] = include_bytes!("../fixtures/bad-mm.bam");
const NOT_A_BAM_SAM: &[u8] = include_bytes!("../fixtures/not-a-bam.sam");

const EXPECTED_5MC: &str = include_str!("../fixtures/expected-5mc.bed");
const EXPECTED_5MC_5HMC: &str = include_str!("../fixtures/expected-5mc-5hmc.bed");
const EXPECTED_HIGH_CONF: &str = include_str!("../fixtures/expected-high-conf.bed");

struct OneByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Read for OneByteReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }
        buf[0] = self.data[self.pos];
        self.pos += 1;
        Ok(1)
    }
}

fn gzip_raw_bam(raw: &[u8], append_bgzf_eof: bool) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    std::io::Write::write_all(&mut enc, raw).unwrap();
    let mut out = enc.finish().unwrap();
    if append_bgzf_eof {
        out.extend_from_slice(&BGZF_EOF_BLOCK);
    }
    out
}

fn encode_seq(seq: &[u8]) -> Vec<u8> {
    let lut = |b: u8| -> u8 {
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
            _ => 15,
        }
    };
    let mut out = Vec::with_capacity(seq.len().div_ceil(2));
    for chunk in seq.chunks(2) {
        let hi = lut(chunk[0]);
        let lo = if chunk.len() == 2 { lut(chunk[1]) } else { 0 };
        out.push((hi << 4) | lo);
    }
    out
}

fn aux_z(tag: [u8; 2], val: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + val.len() + 1);
    out.extend_from_slice(&tag);
    out.push(b'Z');
    out.extend_from_slice(val);
    out.push(0);
    out
}

fn aux_bc(tag: [u8; 2], vals: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + vals.len());
    out.extend_from_slice(&tag);
    out.push(b'B');
    out.push(b'C');
    out.extend_from_slice(&(vals.len() as u32).to_le_bytes());
    out.extend_from_slice(vals);
    out
}

fn build_raw_bam(header_text: &[u8], refs: &[(&[u8], u32)], records: &[Vec<u8>]) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"BAM\x01");
    raw.extend_from_slice(&(header_text.len() as u32).to_le_bytes());
    raw.extend_from_slice(header_text);
    raw.extend_from_slice(&(refs.len() as u32).to_le_bytes());
    for &(name_with_nul, length) in refs {
        raw.extend_from_slice(&(name_with_nul.len() as u32).to_le_bytes());
        raw.extend_from_slice(name_with_nul);
        raw.extend_from_slice(&length.to_le_bytes());
    }
    for rec in records {
        raw.extend_from_slice(&(rec.len() as u32).to_le_bytes());
        raw.extend_from_slice(rec);
    }
    raw
}

#[allow(clippy::too_many_arguments)]
fn build_record(
    ref_id: i32,
    pos: i32,
    read_name: &[u8],
    mapq: u8,
    cigar: &[u32],
    flag: u16,
    seq: &[u8],
    aux: &[u8],
) -> Vec<u8> {
    let mut rec = Vec::new();
    rec.extend_from_slice(&ref_id.to_le_bytes());
    rec.extend_from_slice(&pos.to_le_bytes());
    rec.push(read_name.len() as u8);
    rec.push(mapq);
    rec.extend_from_slice(&4680u16.to_le_bytes());
    rec.extend_from_slice(&(cigar.len() as u16).to_le_bytes());
    rec.extend_from_slice(&flag.to_le_bytes());
    rec.extend_from_slice(&(seq.len() as u32).to_le_bytes());
    rec.extend_from_slice(&(-1i32).to_le_bytes());
    rec.extend_from_slice(&(-1i32).to_le_bytes());
    rec.extend_from_slice(&0i32.to_le_bytes());
    rec.extend_from_slice(read_name);
    for &w in cigar {
        rec.extend_from_slice(&w.to_le_bytes());
    }
    rec.extend_from_slice(&encode_seq(seq));
    rec.resize(rec.len() + seq.len(), 30);
    rec.extend_from_slice(aux);
    rec
}

#[test]
fn fixtures_match_independent_goldens_byte_for_byte() {
    let res_5mc = pileup(SAMPLE_MODS_BAM, &Config::default(), Limits::default()).unwrap();
    assert!(res_5mc.bgzf_eof_present);
    assert_eq!(
        std::str::from_utf8(&res_5mc.to_bed_bytes()).unwrap(),
        EXPECTED_5MC
    );

    let cfg_5mc_5hmc = parse_config(br#"{"modCodes":["m","h"]}"#).unwrap();
    let res_both = pileup(SAMPLE_MODS_BAM, &cfg_5mc_5hmc, Limits::default()).unwrap();
    assert_eq!(
        std::str::from_utf8(&res_both.to_bed_bytes()).unwrap(),
        EXPECTED_5MC_5HMC
    );

    let cfg_hc = parse_config(br#"{"minModProbByte":192,"maxUnmodProbByte":63}"#).unwrap();
    let res_hc = pileup(SAMPLE_MODS_BAM, &cfg_hc, Limits::default()).unwrap();
    assert_eq!(
        std::str::from_utf8(&res_hc.to_bed_bytes()).unwrap(),
        EXPECTED_HIGH_CONF
    );

    let res_none = pileup(NO_MODS_BAM, &Config::default(), Limits::default()).unwrap();
    assert!(res_none.sites.is_empty());
    assert!(res_none.to_bed_bytes().is_empty());
}

#[test]
fn chunking_invariance_with_one_byte_reads_and_streaming_writer() {
    let reader = OneByteReader {
        data: SAMPLE_MODS_BAM,
        pos: 0,
    };
    let mut buf = Vec::new();
    let cfg = Config {
        require_bgzf_eof: true,
        ..Config::default()
    };
    let count = pileup_to_writer(reader, &mut buf, &cfg, Limits::default()).unwrap();
    assert_eq!(count, 15);
    assert_eq!(std::str::from_utf8(&buf).unwrap(), EXPECTED_5MC);
}

#[test]
fn min_mapq_primary_only_and_min_valid_cov_filtering() {
    // minMapq=20 drops r4_rev_5mc_low_mapq (mapq=10).
    let cfg_mapq = Config {
        min_mapq: 20,
        ..Config::default()
    };
    let res_mapq = pileup(SAMPLE_MODS_BAM, &cfg_mapq, Limits::default()).unwrap();
    let text = String::from_utf8(res_mapq.to_bed_bytes()).unwrap();
    // chr1:11 (-) now only has r3 (200 -> mod), so 1.000000 1 1 0 -
    assert!(text.contains("chr1\t11\t12\t1.000000\t1\t1\t0\t-\n"));
    // chr1:15 (-) now only has r3 (implicit 0 -> unmod), so 0.000000 1 0 1 -
    assert!(text.contains("chr1\t15\t16\t0.000000\t1\t0\t1\t-\n"));

    // primaryOnly=false includes r5_secondary (mod at chr1:10) and r6_duplicate (unmod at chr1:10),
    // while still excluding r7_unmapped.
    let cfg_all = Config {
        primary_only: false,
        ..Config::default()
    };
    let res_all = pileup(SAMPLE_MODS_BAM, &cfg_all, Limits::default()).unwrap();
    let text_all = String::from_utf8(res_all.to_bed_bytes()).unwrap();
    // chr1:10 (+) now has R1(230 M) + R2(220 M) + R5(255 M) + R6(0 U) = 3/4 = 0.750000
    assert!(text_all.contains("chr1\t10\t11\t0.750000\t4\t3\t1\t+\n"));

    // minValidCov=2 omits all 1x sites (e.g. chr1:14, chr1:20, chr1:24, all chr2 sites).
    let cfg_cov = Config {
        min_valid_cov: 2,
        ..Config::default()
    };
    let res_cov = pileup(SAMPLE_MODS_BAM, &cfg_cov, Limits::default()).unwrap();
    assert_eq!(res_cov.sites.len(), 8);
    assert!(res_cov.sites.iter().all(|s| s.valid_cov() >= 2));
}

#[test]
fn handles_u_as_t_chebi_codes_n_base_implicit_zero_deltas_and_reverse_opposite_strand() {
    // Test 1: Reverse-aligned read with G-m. (opposite strand of reverse = genomic '+'!),
    // numeric ChEBI series C+21839.,0; skipped cleanly, and U+a.,0; (U normalized to T).
    // SEQ = "ACGTC" (ref pos 0..5):
    //   q_bam: 0(A) 1(C) 2(G) 3(T) 4(C)
    //   orig_seq (revcomp): q_orig=0 -> q_bam=4(G), q_orig=1 -> q_bam=3(A),
    //                       q_orig=2 -> q_bam=2(C), q_orig=3 -> q_bam=1(G), q_orig=4 -> q_bam=0(T)
    //   G's in orig_seq: q_orig=0 (q_bam=4, ref 4, SEQ=C -> genomic '+'),
    //                    q_orig=3 (q_bam=1, ref 1, SEQ=C -> genomic '+')
    let mut aux = aux_z(*b"MM", b"C+21839.,0;G-m.,0,0;U+a.,0;");
    aux.extend_from_slice(&aux_bc(*b"ML", &[240, 220, 10, 200]));
    let r1 = build_record(0, 0, b"r_rev_opp\0", 60, &[5 << 4], 16, b"ACGTC", &aux);

    // Test 2: Forward read with empty delta implicit C+m.; (no ML tag needed!) -> all C's unmod.
    let aux2 = aux_z(*b"MM", b"C+m.;");
    let r2 = build_record(0, 0, b"r_imp_empty\0", 60, &[5 << 4], 0, b"ACGTC", &aux2);

    // Test 3: Forward read with omitted mode char (C+m,0 defaults to implicit '.') + N+m?,3
    // SEQ = "ACGTC": C at q=1 (ref 1) and q=4 (ref 4). C+m,0 sets q=1=230, q=4=0 (implicit).
    // N+m?,3 hits q=3 (T, ignored for base=C).
    let mut aux3 = aux_z(*b"MM", b"C+m,0;N+m?,3;");
    aux3.extend_from_slice(&aux_bc(*b"ML", &[230, 250]));
    let r3 = build_record(0, 0, b"r_omitted_mode\0", 60, &[5 << 4], 0, b"ACGTC", &aux3);

    // Test 4: Read with mapq=255 (unavailable): included when minMapq=0, excluded when minMapq=1.
    let mut aux4 = aux_z(*b"MM", b"C+m.,0;");
    aux4.extend_from_slice(&aux_bc(*b"ML", &[240]));
    let r4 = build_record(0, 0, b"r_mapq255\0", 255, &[5 << 4], 0, b"ACGTC", &aux4);

    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\0", 100)], &[r1, r2, r3, r4]),
        true,
    );

    // With minMapq=1: r4 is excluded!
    // ref 1 (+): r1(10 U) + r2(0 U) + r3(230 M) => 1/3 = 0.333333
    // ref 4 (+): r1(220 M) + r2(0 U) + r3(0 U) => 1/3 = 0.333333
    let cfg = Config {
        min_mapq: 1,
        ..Config::default()
    };
    let out = String::from_utf8(
        pileup(bam.as_slice(), &cfg, Limits::default())
            .unwrap()
            .to_bed_bytes(),
    )
    .unwrap();
    assert_eq!(
        out,
        "chr1\t1\t2\t0.333333\t3\t1\t2\t+\nchr1\t4\t5\t0.333333\t3\t1\t2\t+\n"
    );

    // With base="T", modCodes=["a"], minMapq=1: r1 has U+a.,0 (q_orig=4 -> q_bam=0 -> ref 0, strand '-', prob=200)!
    let cfg_t = Config {
        base: CanonicalBase::T,
        mod_codes: vec![b'a'],
        min_mapq: 1,
        ..Config::default()
    };
    let out_t = String::from_utf8(
        pileup(bam.as_slice(), &cfg_t, Limits::default())
            .unwrap()
            .to_bed_bytes(),
    )
    .unwrap();
    assert_eq!(out_t, "chr1\t0\t1\t1.000000\t1\t1\t0\t-\n");
}

#[test]
fn saturating_probability_sum_and_cg_long_cigar_projection() {
    // Multi-mod series C+mh.,0; with ML=[200, 180] -> saturating_add = 255 >= 255!
    // Also uses SAMv1 §4.2.2 CG:B,I long-CIGAR sentinel (4S 4N inline, real CIGAR 4M in CG:B,I).
    let mut aux = Vec::new();
    // CG:B,I with single 4M op
    aux.extend_from_slice(b"CGBI");
    aux.extend_from_slice(&1u32.to_le_bytes());
    aux.extend_from_slice(&(4u32 << 4).to_le_bytes());
    aux.extend_from_slice(&aux_z(*b"MM", b"C+mh.,0;"));
    aux.extend_from_slice(&aux_bc(*b"ML", &[200, 180]));

    let sentinel_cigar = [(4u32 << 4) | 4, (4u32 << 4) | 3]; // 4S 4N
    let rec = build_record(0, 100, b"long_cg\0", 60, &sentinel_cigar, 0, b"CGAT", &aux);
    let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\0", 500)], &[rec]), true);

    let cfg = Config {
        mod_codes: vec![b'm', b'h'],
        min_mod_prob_byte: 255,
        max_unmod_prob_byte: 254,
        ..Config::default()
    };
    let out = String::from_utf8(
        pileup(bam.as_slice(), &cfg, Limits::default())
            .unwrap()
            .to_bed_bytes(),
    )
    .unwrap();
    assert_eq!(out, "chr1\t100\t101\t1.000000\t1\t1\t0\t+\n");
}

#[test]
fn fails_closed_phi_safely_on_malformed_mm_ml_and_limits() {
    // 1. bad-mm.bam fixture must fail with exit 2 (invalid_mod_tag), record=0, no PHI leak!
    let err = pileup(BAD_MM_BAM, &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_mod_tag");
    assert_eq!(err.record_index(), Some(0));
    let msg = err.to_string();
    assert!(!msg.contains("PATIENT_SECRET_QNAME_001"));
    assert!(!msg.contains("CGATCGAT"));
    assert!(!msg.contains("C+m.,0,0"));

    // 2. Plain-text SAM fails with invalid_bam_magic (exit 2).
    let sam_err = pileup(NOT_A_BAM_SAM, &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(sam_err.exit_code(), 2);
    assert_eq!(sam_err.kind_name(), "invalid_bam_magic");

    // 3. Decompression bomb limit fails with exit 4 (decompressed_too_large).
    let bomb_err = pileup(SAMPLE_MODS_BAM, &Config::default(), Limits::new(32)).unwrap_err();
    assert_eq!(bomb_err.exit_code(), 4);
    assert_eq!(bomb_err.kind_name(), "decompressed_too_large");

    // 4. Various malformed MM/ML constructs fail with invalid_mod_tag (exit 2).
    for (mm, ml_opt) in [
        (&b"X+m.,0;"[..], Some(&[200u8][..])),  // invalid base
        (&b"C*m.,0;"[..], Some(&[200u8][..])),  // invalid strand
        (&b"C+m1.,0;"[..], Some(&[200u8][..])), // mixed letter + digit mod
        (&b"C+m.,5;"[..], Some(&[200u8][..])),  // delta exceeds C count in CGAT
        (&b"C+m.,0;"[..], None),                // missing ML when delta present
        (&b"C+m.;"[..], Some(&[200u8][..])),    // extra ML when 0 deltas
        (&b"C+m.,0;;"[..], Some(&[200u8][..])), // empty series segment
        (&b"C+m.,0,"[..], Some(&[200u8][..])),  // empty delta token
        (&b"C+m.,-1;"[..], Some(&[200u8][..])), // negative delta
    ] {
        let mut aux = aux_z(*b"MM", mm);
        if let Some(ml) = ml_opt {
            aux.extend_from_slice(&aux_bc(*b"ML", ml));
        }
        let rec = build_record(0, 0, b"SECRET_NAME\0", 60, &[4 << 4], 0, b"CGAT", &aux);
        let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\0", 100)], &[rec]), true);
        let e = pileup(bam.as_slice(), &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(
            e.exit_code(),
            2,
            "failed for MM={:?}",
            std::str::from_utf8(mm)
        );
        assert_eq!(e.kind_name(), "invalid_mod_tag");
        assert!(!e.to_string().contains("SECRET_NAME"));
    }

    // 5. requireBgzfEof=true rejects BAM without 28-byte EOF block.
    let no_eof_bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\0", 100)], &[]), false);
    let eof_err = pileup(
        no_eof_bam.as_slice(),
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(eof_err.exit_code(), 2);
    assert_eq!(eof_err.kind_name(), "missing_bgzf_eof");
}

#[test]
fn huge_cigar_match_finishes_fast_and_clamps_to_l_seq() {
    // l_seq = 4 ("CGAT"), CIGAR = 268435455M ((268435455 << 4) | 0).
    let cigar_op: u32 = 268_435_455u32 << 4;
    let mut aux = aux_z(*b"MM", b"C+m.,0;");
    aux.extend_from_slice(&aux_bc(*b"ML", &[240u8]));
    let rec = build_record(0, 10, b"r_huge\0", 60, &[cigar_op], 0, b"CGAT", &aux);
    let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\0", 1000)], &[rec]), true);

    let t0 = std::time::Instant::now();
    let res = pileup(bam.as_slice(), &Config::default(), Limits::default()).unwrap();
    assert!(
        t0.elapsed().as_secs() < 5,
        "oversized CIGAR took too long: {:?}",
        t0.elapsed()
    );
    assert_eq!(res.sites.len(), 1);
    assert_eq!(res.sites[0].start, 10);
    assert_eq!(res.sites[0].mod_count, 1);
}

#[test]
fn duplex_plus_and_minus_calls_at_same_position_are_independent() {
    // Explicit duplex tags: C+m? on pos 5 (mod=240) and G-m? on pos 6 (unmod=10).
    let mut aux = aux_z(*b"MM", b"C+m?,0;G-m?,0;");
    aux.extend_from_slice(&aux_bc(*b"ML", &[240u8, 10u8]));
    let rec = build_record(0, 5, b"r_dup\0", 60, &[2 << 4], 0, b"CG", &aux);
    let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\0", 100)], &[rec]), true);

    let res = pileup(bam.as_slice(), &Config::default(), Limits::default()).unwrap();
    assert_eq!(res.sites.len(), 2);
    let plus = res
        .sites
        .iter()
        .find(|s| s.start == 5 && s.strand == moonwater_bam_mod_pileup::Strand::Plus)
        .unwrap();
    let minus = res
        .sites
        .iter()
        .find(|s| s.start == 6 && s.strand == moonwater_bam_mod_pileup::Strand::Minus)
        .unwrap();
    assert_eq!((plus.mod_count, plus.unmod_count), (1, 0));
    assert_eq!((minus.mod_count, minus.unmod_count), (0, 1));

    // Implicit duplex tags: verify + and - strand probability buffers remain isolated.
    let mut aux2 = aux_z(*b"MM", b"C+m.,0;G-m.,0;");
    aux2.extend_from_slice(&aux_bc(*b"ML", &[240u8, 250u8]));
    let rec2 = build_record(0, 0, b"r_dup2\0", 60, &[4 << 4], 0, b"CCGG", &aux2);
    let bam2 = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\0", 100)], &[rec2]), true);
    let res2 = pileup(bam2.as_slice(), &Config::default(), Limits::default()).unwrap();
    // C@0 (+, mod=1), C@1 (+, unmod=1), G@2 (-, mod=1), G@3 (-, unmod=1)
    assert_eq!(res2.sites.len(), 4);
    assert_eq!(res2.sites[0].mod_count, 1);
    assert_eq!(res2.sites[1].unmod_count, 1);
    assert_eq!(res2.sites[2].mod_count, 1);
    assert_eq!(res2.sites[3].unmod_count, 1);
}
