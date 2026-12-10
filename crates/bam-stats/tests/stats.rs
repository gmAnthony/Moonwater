//! Conformance, edge-case, malformed-input, CG long-CIGAR, limit, and PHI-safety
//! tests for `moonwater-bam-stats` (`moonwater.bam-stats` v0.1.0).

use std::io::{self, Read};

use flate2::write::GzEncoder;
use flate2::Compression;
use moonwater_bam_stats::{analyze, Config, Limits, BGZF_EOF_BLOCK};

const SAMPLE_BAM: &[u8] = include_bytes!("../fixtures/sample.bam");
const EXPECTED_SAMPLE: &str = include_str!("../fixtures/expected-sample.json");

const EMPTY_BAM: &[u8] = include_bytes!("../fixtures/empty.bam");
const EXPECTED_EMPTY: &str = include_str!("../fixtures/expected-empty.json");

const NO_EOF_BAM: &[u8] = include_bytes!("../fixtures/no-eof.bam");
const EXPECTED_NO_EOF: &str = include_str!("../fixtures/expected-no-eof.json");

const NOT_A_BAM_SAM: &[u8] = include_bytes!("../fixtures/not-a-bam.sam");
const TRUNCATED_BAM: &[u8] = include_bytes!("../fixtures/truncated.bam");

struct OneByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Read for OneByteReader<'a> {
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
    l_seq: u32,
    next_ref_id: i32,
    next_pos: i32,
    tlen: i32,
    aux: &[u8],
) -> Vec<u8> {
    let mut rec = Vec::new();
    rec.extend_from_slice(&ref_id.to_le_bytes());
    rec.extend_from_slice(&pos.to_le_bytes());
    rec.push(read_name.len() as u8);
    rec.push(mapq);
    rec.extend_from_slice(&4680u16.to_le_bytes()); // bin
    rec.extend_from_slice(&(cigar.len() as u16).to_le_bytes());
    rec.extend_from_slice(&flag.to_le_bytes());
    rec.extend_from_slice(&l_seq.to_le_bytes());
    rec.extend_from_slice(&next_ref_id.to_le_bytes());
    rec.extend_from_slice(&next_pos.to_le_bytes());
    rec.extend_from_slice(&tlen.to_le_bytes());
    rec.extend_from_slice(read_name);
    for &w in cigar {
        rec.extend_from_slice(&w.to_le_bytes());
    }
    rec.resize(rec.len() + (l_seq as usize).div_ceil(2), 0x11);
    rec.resize(rec.len() + l_seq as usize, 30);
    rec.extend_from_slice(aux);
    rec
}

#[test]
fn fixtures_match_independent_goldens_byte_for_byte() {
    let cfg = Config::default();

    let s = analyze(SAMPLE_BAM, &cfg, Limits::default()).unwrap();
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        EXPECTED_SAMPLE.trim_end()
    );

    let e = analyze(EMPTY_BAM, &cfg, Limits::default()).unwrap();
    assert_eq!(
        std::str::from_utf8(&e.to_canonical_json()).unwrap(),
        EXPECTED_EMPTY.trim_end()
    );

    let n = analyze(NO_EOF_BAM, &cfg, Limits::default()).unwrap();
    assert_eq!(
        std::str::from_utf8(&n.to_canonical_json()).unwrap(),
        EXPECTED_NO_EOF.trim_end()
    );
    assert!(!n.header.bgzf_eof_present);
}

#[test]
fn chunking_invariance_with_one_byte_reads() {
    let reader = OneByteReader {
        data: SAMPLE_BAM,
        pos: 0,
    };
    let s = analyze(
        reader,
        &Config {
            require_bgzf_eof: true,
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        EXPECTED_SAMPLE.trim_end()
    );
}

#[test]
fn require_bgzf_eof_enforces_28_byte_marker() {
    let strict = Config {
        require_bgzf_eof: true,
    };
    assert!(analyze(SAMPLE_BAM, &strict, Limits::default()).is_ok());
    assert!(analyze(EMPTY_BAM, &strict, Limits::default()).is_ok());

    let err = analyze(NO_EOF_BAM, &strict, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
}

#[test]
fn rejects_non_bam_magic_and_corrupt_streams() {
    let cfg = Config::default();

    for input in [
        b"" as &[u8],
        NOT_A_BAM_SAM,
        b"CRAM\x03\x00\x00\x00",
        b"BAM\x01\x00\x00\x00\x00\x00\x00\x00\x00", // uncompressed BAM
        b"not a bam at all",
    ] {
        let err = analyze(input, &cfg, Limits::default()).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.kind_name(), "invalid_bam_magic");
    }

    // Valid gzip wrapping plain-text SAM (inner magic != BAM\x01)
    let gz_sam = gzip_raw_bam(NOT_A_BAM_SAM, false);
    let err = analyze(gz_sam.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_bam_magic");

    // Trailing non-gzip garbage after valid BAM
    let mut with_garbage = SAMPLE_BAM.to_vec();
    with_garbage.extend_from_slice(b"JUNK");
    let err = analyze(with_garbage.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_gzip");

    // Truncated BAM record
    let err = analyze(TRUNCATED_BAM, &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "truncated_bam_record");
    assert_eq!(err.record_index(), Some(0));
}

#[test]
fn rejects_malformed_headers_and_records_phi_safely() {
    let cfg = Config::default();

    // Header reference with l_name == 1 (empty name)
    let bad_hdr = gzip_raw_bam(&build_raw_bam(b"", &[(b"\x00", 100)], &[]), true);
    let err = analyze(bad_hdr.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_bam_header");

    // Header reference missing trailing NUL
    let bad_nul = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1", 100)], &[]), true);
    let err = analyze(bad_nul.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_bam_header");

    // Out-of-range ref_id with PHI sentinel read name — must never echo sentinel!
    let phi_qname = b"PATIENT_SECRET_QNAME_999\x00";
    let bad_ref = build_record(5, 10, phi_qname, 60, &[4 << 4], 0, 4, -1, -1, 0, &[]);
    let bam = gzip_raw_bam(
        &build_raw_bam(
            b"@CO\tPATIENT_SECRET_HDR_777\n",
            &[(b"chr1\x00", 100)],
            &[bad_ref],
        ),
        true,
    );
    let err = analyze(bam.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_ref_id");
    assert_eq!(err.record_index(), Some(0));
    let msg = err.to_string();
    assert!(!msg.contains("PATIENT_SECRET_QNAME_999"));
    assert!(!msg.contains("PATIENT_SECRET_HDR_777"));

    // Invalid CIGAR op == 9
    let bad_cigar = build_record(0, 10, phi_qname, 60, &[(4 << 4) | 9], 0, 4, -1, -1, 0, &[]);
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 100)], &[bad_cigar]),
        true,
    );
    let err = analyze(bam.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_cigar_op");
    assert!(!err.to_string().contains("PATIENT_SECRET_QNAME_999"));

    // Read name missing trailing NUL
    let no_nul_rn = build_record(0, 10, b"PATIENT_NONUL", 60, &[4 << 4], 0, 4, -1, -1, 0, &[]);
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 100)], &[no_nul_rn]),
        true,
    );
    let err = analyze(bam.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_bam_record");
    assert!(!err.to_string().contains("PATIENT_NONUL"));

    // Malicious huge l_seq exceeding block_size (checked arithmetic, no panic/OOM)
    let mut overflow_rec = build_record(0, 10, b"r\x00", 60, &[], 0, 0, -1, -1, 0, &[]);
    overflow_rec[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 100)], &[overflow_rec]),
        true,
    );
    let err = analyze(bam.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_bam_record");
}

#[test]
fn decodes_samv1_cg_long_cigar_aux_tag() {
    // SAMv1 §4.2.2: dummy CIGAR = [10S, 100N], real CIGAR in CG:B,I = [5M, 2I, 3M]
    let mut aux = Vec::new();
    // Preceding unrelated tag: RG:Z:grp1\0
    aux.extend_from_slice(b"RGZgrp1\x00");
    // Preceding int tag: NM:i:2
    aux.extend_from_slice(b"NMi");
    aux.extend_from_slice(&2i32.to_le_bytes());
    // CG:B,I with 3 ops: 5M (op 0), 2I (op 1), 3M (op 0)
    aux.extend_from_slice(b"CGBI");
    aux.extend_from_slice(&3u32.to_le_bytes());
    aux.extend_from_slice(&(5u32 << 4).to_le_bytes());
    aux.extend_from_slice(&((2u32 << 4) | 1).to_le_bytes());
    aux.extend_from_slice(&(3u32 << 4).to_le_bytes());

    let rec = build_record(
        0,
        10,
        b"long_read\x00",
        60,
        &[(10 << 4) | 4, (100 << 4) | 3],
        0,
        10,
        -1,
        -1,
        0,
        &aux,
    );
    let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\x00", 1000)], &[rec]), true);
    let stats = analyze(bam.as_slice(), &Config::default(), Limits::default()).unwrap();
    assert_eq!(stats.cigar_ops.m, 8);
    assert_eq!(stats.cigar_ops.i, 2);
    assert_eq!(stats.cigar_ops.s, 0);
    assert_eq!(stats.cigar_ops.n, 0);

    // Malformed aux in a CG-candidate record fails closed with invalid_aux_data
    let bad_rec = build_record(
        0,
        10,
        b"long_read\x00",
        60,
        &[(10 << 4) | 4, (100 << 4) | 3],
        0,
        10,
        -1,
        -1,
        0,
        b"CG", // truncated 2-byte aux
    );
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 1000)], &[bad_rec]),
        true,
    );
    let err = analyze(bam.as_slice(), &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_aux_data");
}

#[test]
fn enforces_execution_limits_with_exit_code_4() {
    let cfg = Config::default();

    // max_decompressed_bytes
    let err = analyze(SAMPLE_BAM, &cfg, Limits::new(32)).unwrap_err();
    assert_eq!(err.exit_code(), 4);
    assert_eq!(err.kind_name(), "decompressed_too_large");

    // max_references
    let lim = Limits {
        max_references: 1,
        ..Limits::default()
    };
    let err = analyze(SAMPLE_BAM, &cfg, lim).unwrap_err();
    assert_eq!(err.exit_code(), 4);
    assert_eq!(err.kind_name(), "too_many_references");

    // max_ref_name_bytes
    let lim = Limits {
        max_ref_name_bytes: 3,
        ..Limits::default()
    };
    let err = analyze(SAMPLE_BAM, &cfg, lim).unwrap_err();
    assert_eq!(err.exit_code(), 4);
    assert_eq!(err.kind_name(), "ref_name_too_long");
}

#[test]
fn extracts_header_sort_order_and_handles_missing_hd() {
    let bam_no_hd = gzip_raw_bam(
        &build_raw_bam(b"@SQ\tSN:chr1\tLN:100\n", &[(b"chr1\x00", 100)], &[]),
        true,
    );
    let stats = analyze(bam_no_hd.as_slice(), &Config::default(), Limits::default()).unwrap();
    assert_eq!(stats.header.sort_order, None);

    let bam_qn = gzip_raw_bam(
        &build_raw_bam(
            b"@HD\tVN:1.6\tSO:queryname\r\n@SQ\tSN:chr1\tLN:100\r\n",
            &[(b"chr1\x00", 100)],
            &[],
        ),
        true,
    );
    let stats = analyze(bam_qn.as_slice(), &Config::default(), Limits::default()).unwrap();
    assert_eq!(stats.header.sort_order.as_deref(), Some("queryname"));
}
