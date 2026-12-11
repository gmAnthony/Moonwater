//! Parity, chunk-invariance (1 B / 13 B / 64 B / full), multi-member BGZF,
//! gzip-bomb, and error-equivalence tests comparing [`PushBamDecoder`] against
//! [`BamReader`] across all workspace BAM fixtures and adversarial inputs.

use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;
use moonwater_bamio::{
    BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, Limits, PushBamDecoder, PushBamError,
    BGZF_EOF_BLOCK, FLAG_PAIRED, FLAG_PROPER_PAIR, FLAG_READ1,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnedRecord {
    record_index: u64,
    ref_id: i32,
    pos: i32,
    mapq: u8,
    bin: u16,
    flag: u16,
    l_seq: u32,
    next_ref_id: i32,
    next_pos: i32,
    tlen: i32,
    read_name: Vec<u8>,
    cigar_words: Vec<u32>,
    effective_cigar: Result<Vec<(CigarOp, u32)>, &'static str>,
    seq_packed: Vec<u8>,
    qual: Vec<u8>,
    aux: Vec<u8>,
}

impl OwnedRecord {
    fn from_buf(rec: &BamRecordBuf) -> Self {
        let effective_cigar = rec
            .effective_cigar_ops()
            .map(|it| it.collect())
            .map_err(|e| e.kind_name());
        Self {
            record_index: rec.record_index(),
            ref_id: rec.ref_id(),
            pos: rec.pos(),
            mapq: rec.mapq(),
            bin: rec.bin(),
            flag: rec.flag(),
            l_seq: rec.l_seq(),
            next_ref_id: rec.next_ref_id(),
            next_pos: rec.next_pos(),
            tlen: rec.tlen(),
            read_name: rec.read_name_bytes().to_vec(),
            cigar_words: rec.cigar_words().to_vec(),
            effective_cigar,
            seq_packed: rec.seq_packed().to_vec(),
            qual: rec.qual_bytes().to_vec(),
            aux: rec.aux_bytes().to_vec(),
        }
    }
}

type DecodedBam = (BamHeader, bool, Vec<OwnedRecord>);
type BamErrSummary = (&'static str, Option<u64>);

#[derive(Debug, PartialEq, Eq)]
struct PullOutcome {
    result: Result<DecodedBam, BamErrSummary>,
}

fn run_pull(bytes: &[u8], limits: Limits, require_bgzf_eof: bool) -> PullOutcome {
    let mut reader = match BamReader::new(bytes, limits) {
        Ok(r) => r,
        Err(e) => {
            return PullOutcome {
                result: Err((e.kind_name(), e.record_index())),
            }
        }
    };
    let header = reader.header().clone();
    let mut rec = BamRecordBuf::new();
    let mut records = Vec::new();
    loop {
        match reader.next_record(&mut rec) {
            Ok(true) => records.push(OwnedRecord::from_buf(&rec)),
            Ok(false) => break,
            Err(e) => {
                return PullOutcome {
                    result: Err((e.kind_name(), e.record_index())),
                }
            }
        }
    }
    match reader.finish(require_bgzf_eof) {
        Ok(bgzf_eof) => PullOutcome {
            result: Ok((header, bgzf_eof, records)),
        },
        Err(e) => PullOutcome {
            result: Err((e.kind_name(), e.record_index())),
        },
    }
}

fn run_push(
    bytes: &[u8],
    limits: Limits,
    require_bgzf_eof: bool,
    chunk_size: usize,
) -> PullOutcome {
    let mut decoder = PushBamDecoder::with_require_bgzf_eof(limits, require_bgzf_eof);
    let mut records = Vec::new();
    let mut on_rec = |_hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), ()> {
        records.push(OwnedRecord::from_buf(rec));
        Ok(())
    };

    if chunk_size == usize::MAX {
        if let Err(PushBamError::Bam(e)) = decoder.push(bytes, &mut on_rec) {
            return PullOutcome {
                result: Err((e.kind_name(), e.record_index())),
            };
        }
    } else {
        for chunk in bytes.chunks(chunk_size) {
            if let Err(PushBamError::Bam(e)) = decoder.push(chunk, &mut on_rec) {
                return PullOutcome {
                    result: Err((e.kind_name(), e.record_index())),
                };
            }
        }
    }

    match decoder.finish(&mut on_rec) {
        Ok((header, bgzf_eof)) => PullOutcome {
            result: Ok((header, bgzf_eof, records)),
        },
        Err(PushBamError::Bam(e)) => PullOutcome {
            result: Err((e.kind_name(), e.record_index())),
        },
        Err(PushBamError::Callback(())) => unreachable!(),
    }
}

fn assert_parity_all_chunks(label: &str, bytes: &[u8], limits: Limits, require_bgzf_eof: bool) {
    let expected = run_pull(bytes, limits, require_bgzf_eof);
    for chunk_size in [1usize, 13, 64, usize::MAX] {
        let actual = run_push(bytes, limits, require_bgzf_eof, chunk_size);
        assert_eq!(
            actual, expected,
            "PushBamDecoder mismatch vs BamReader for `{label}` (chunk_size={chunk_size}, require_bgzf_eof={require_bgzf_eof})"
        );
    }
}

fn gzip_member(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).unwrap();
    enc.finish().unwrap()
}

/// Compress `raw` into many small concatenated gzip/BGZF-style members plus optional EOF block.
fn multi_member_gzip(raw: &[u8], member_payload_len: usize, append_eof: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if raw.is_empty() {
        out.extend_from_slice(&gzip_member(&[]));
    } else {
        for piece in raw.chunks(member_payload_len) {
            out.extend_from_slice(&gzip_member(piece));
        }
    }
    if append_eof {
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
    aux: &[u8],
) -> Vec<u8> {
    let seq = vec![0x12u8; (l_seq as usize).div_ceil(2)];
    let qual = vec![35u8; l_seq as usize];
    let mut rec = Vec::new();
    rec.extend_from_slice(&ref_id.to_le_bytes());
    rec.extend_from_slice(&pos.to_le_bytes());
    rec.push(read_name.len() as u8);
    rec.push(mapq);
    rec.extend_from_slice(&4680u16.to_le_bytes());
    rec.extend_from_slice(&(cigar.len() as u16).to_le_bytes());
    rec.extend_from_slice(&flag.to_le_bytes());
    rec.extend_from_slice(&l_seq.to_le_bytes());
    rec.extend_from_slice(&(-1i32).to_le_bytes());
    rec.extend_from_slice(&(-1i32).to_le_bytes());
    rec.extend_from_slice(&0i32.to_le_bytes());
    rec.extend_from_slice(read_name);
    for &w in cigar {
        rec.extend_from_slice(&w.to_le_bytes());
    }
    rec.extend_from_slice(&seq);
    rec.extend_from_slice(&qual);
    rec.extend_from_slice(aux);
    rec
}

#[test]
fn matches_bam_reader_across_all_workspace_fixtures() {
    let fixtures: &[(&str, &[u8])] = &[
        (
            "bam-stats/sample.bam",
            include_bytes!("../../bam-stats/fixtures/sample.bam"),
        ),
        (
            "bam-stats/empty.bam",
            include_bytes!("../../bam-stats/fixtures/empty.bam"),
        ),
        (
            "bam-stats/no-eof.bam",
            include_bytes!("../../bam-stats/fixtures/no-eof.bam"),
        ),
        (
            "bam-stats/truncated.bam",
            include_bytes!("../../bam-stats/fixtures/truncated.bam"),
        ),
        (
            "bam-stats/not-a-bam.sam",
            include_bytes!("../../bam-stats/fixtures/not-a-bam.sam"),
        ),
        (
            "bam-depth/sample.bam",
            include_bytes!("../../bam-depth/fixtures/sample.bam"),
        ),
        (
            "bam-mod-pileup/sample-mods.bam",
            include_bytes!("../../bam-mod-pileup/fixtures/sample-mods.bam"),
        ),
        (
            "bam-mod-pileup/no-mods.bam",
            include_bytes!("../../bam-mod-pileup/fixtures/no-mods.bam"),
        ),
        (
            "bam-mod-pileup/bad-mm.bam",
            include_bytes!("../../bam-mod-pileup/fixtures/bad-mm.bam"),
        ),
        (
            "bam-mod-pileup/not-a-bam.sam",
            include_bytes!("../../bam-mod-pileup/fixtures/not-a-bam.sam"),
        ),
        (
            "bam-allele-counts/sample.bam",
            include_bytes!("../../bam-allele-counts/fixtures/sample.bam"),
        ),
    ];

    for &(name, data) in fixtures {
        assert_parity_all_chunks(name, data, Limits::default(), false);
        assert_parity_all_chunks(name, data, Limits::default(), true);
    }
}

#[test]
fn handles_multi_member_bgzf_single_member_gzip_and_long_cg_cigar() {
    let header_text = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:50000\n";
    // Build a record with SAMv1 §4.2.2 CG:B,I long CIGAR sentinel (`6S 10N`) + aux array.
    let mut cg_aux = Vec::new();
    cg_aux.extend_from_slice(b"CGBI");
    cg_aux.extend_from_slice(&2u32.to_le_bytes());
    cg_aux.extend_from_slice(&(6u32 << 4).to_le_bytes()); // 6M
    cg_aux.extend_from_slice(&((4u32 << 4) | 2).to_le_bytes()); // 4D
    cg_aux.extend_from_slice(b"NM");
    cg_aux.push(b'C');
    cg_aux.push(1);

    let mut records = Vec::new();
    for i in 0..40u32 {
        let name = format!("read_{i:03}\0");
        if i == 17 {
            records.push(build_record(
                0,
                100 + i as i32 * 5,
                name.as_bytes(),
                60,
                &[(6u32 << 4) | 4, (10u32 << 4) | 3],
                FLAG_PAIRED | FLAG_PROPER_PAIR | FLAG_READ1,
                6,
                &cg_aux,
            ));
        } else {
            records.push(build_record(
                0,
                100 + i as i32 * 5,
                name.as_bytes(),
                42,
                &[(12u32 << 4)],
                FLAG_PAIRED | FLAG_READ1,
                12,
                b"RGZgroup1\0",
            ));
        }
    }

    let raw = build_raw_bam(header_text, &[(b"chr1\0", 50_000)], &records);

    // 1. Multi-member stream split every 73 bytes (~35 members) + BGZF EOF block.
    let multi_with_eof = multi_member_gzip(&raw, 73, true);
    assert_parity_all_chunks("multi_with_eof", &multi_with_eof, Limits::default(), false);
    assert_parity_all_chunks("multi_with_eof", &multi_with_eof, Limits::default(), true);

    // 2. Multi-member stream without BGZF EOF block.
    let multi_no_eof = multi_member_gzip(&raw, 73, false);
    assert_parity_all_chunks("multi_no_eof", &multi_no_eof, Limits::default(), false);
    assert_parity_all_chunks("multi_no_eof", &multi_no_eof, Limits::default(), true);

    // 3. Single-member RFC 1952 gzip with and without BGZF EOF block.
    let mut single_with_eof = gzip_member(&raw);
    single_with_eof.extend_from_slice(&BGZF_EOF_BLOCK);
    assert_parity_all_chunks("single_with_eof", &single_with_eof, Limits::default(), true);

    let single_no_eof = gzip_member(&raw);
    assert_parity_all_chunks("single_no_eof", &single_no_eof, Limits::default(), false);
    assert_parity_all_chunks("single_no_eof", &single_no_eof, Limits::default(), true);
}

#[test]
fn rejects_corrupt_gzip_trailing_garbage_magic_and_truncated_bam_identically() {
    let valid_raw = build_raw_bam(
        b"@HD\tVN:1.6\tSO:unsorted\n",
        &[(b"chr1\0", 1000)],
        &[build_record(
            0,
            10,
            b"r1\0",
            60,
            &[4 << 4],
            0,
            4,
            b"NM\x43\x00",
        )],
    );
    let valid_gz = multi_member_gzip(&valid_raw, 40, true);

    // Corrupt CRC byte near end of first member and near end of stream.
    let mut bad_crc = gzip_member(&valid_raw);
    let len = bad_crc.len();
    bad_crc[len - 5] ^= 0xFF;

    // Trailing garbage byte after valid gzip/BGZF stream.
    let mut trailing_garbage = valid_gz.clone();
    trailing_garbage.push(0x00);

    // Truncated 2nd member header (0x1f 0x8b) after valid gzip/BGZF stream.
    let mut trailing_partial_member = valid_gz.clone();
    trailing_partial_member.extend_from_slice(&[0x1f, 0x8b]);

    // Gzipped plain-text SAM (valid gzip, invalid BAM magic).
    let gz_sam = gzip_member(b"@HD\tVN:1.6\n");

    // Gzipped 2-byte stream (shorter than 4-byte BAM\x01 magic).
    let gz_short = gzip_member(b"BA");

    // Truncated raw BAM inside valid gzip (mid header and mid record).
    let gz_trunc_l_text = gzip_member(&valid_raw[..6]);
    let gz_trunc_header_text = gzip_member(&valid_raw[..15]);
    let gz_trunc_record = gzip_member(&valid_raw[..valid_raw.len() - 5]);

    // Invalid CIGAR op (code 9 > 8).
    let bad_cigar_raw = build_raw_bam(
        b"",
        &[(b"chr1\0", 100)],
        &[build_record(0, 0, b"r\0", 60, &[(4 << 4) | 9], 0, 4, &[])],
    );
    let bad_cigar_gz = gzip_member(&bad_cigar_raw);

    // Out-of-range ref_id (ref_id = 5 with only 1 reference).
    let bad_ref_raw = build_raw_bam(
        b"",
        &[(b"chr1\0", 100)],
        &[build_record(5, 0, b"r\0", 60, &[], 0, 0, &[])],
    );
    let bad_ref_gz = gzip_member(&bad_ref_raw);

    let cases: &[(&str, &[u8])] = &[
        ("empty", b""),
        ("plain_sam", b"@HD\tVN:1.6\n"),
        ("cram_magic", b"CRAM\x03\x00\x00\x00"),
        ("raw_uncompressed_bam", &valid_raw),
        ("two_byte_gz", &[0x1f, 0x8b]),
        ("three_byte_gz", &[0x1f, 0x8b, 0x08]),
        ("bad_crc", &bad_crc),
        ("trailing_garbage", &trailing_garbage),
        ("trailing_partial_member", &trailing_partial_member),
        ("gz_sam", &gz_sam),
        ("gz_short", &gz_short),
        ("gz_trunc_l_text", &gz_trunc_l_text),
        ("gz_trunc_header_text", &gz_trunc_header_text),
        ("gz_trunc_record", &gz_trunc_record),
        ("bad_cigar_op", &bad_cigar_gz),
        ("bad_ref_id", &bad_ref_gz),
    ];

    for &(label, data) in cases {
        assert_parity_all_chunks(label, data, Limits::default(), false);
    }
}

#[test]
fn enforces_incremental_max_decompressed_bytes_on_gzip_bomb() {
    // 2 MiB of zeros compresses down to ~2 KiB.
    let zeros = vec![0u8; 2 * 1024 * 1024];
    let mut raw = b"BAM\x01".to_vec();
    raw.extend_from_slice(&(zeros.len() as u32).to_le_bytes());
    raw.extend_from_slice(&zeros);
    raw.extend_from_slice(&0u32.to_le_bytes());
    let bomb = gzip_member(&raw);
    assert!(bomb.len() < 16 * 1024, "bomb should compress tightly");

    let tight_limits = Limits::new(64 * 1024);
    for chunk_size in [1usize, 13, 64, bomb.len()] {
        let mut decoder = PushBamDecoder::new(tight_limits);
        let mut hit = None;
        let mut cb = |_: &BamHeader, _: &BamRecordBuf| -> Result<(), ()> { Ok(()) };
        for chunk in bomb.chunks(chunk_size) {
            if let Err(PushBamError::Bam(err)) = decoder.push(chunk, &mut cb) {
                hit = Some(err);
                break;
            }
        }
        if hit.is_none() {
            if let Err(PushBamError::Bam(err)) = decoder.finish(&mut cb) {
                hit = Some(err);
            }
        }
        match hit {
            Some(BamError::DecompressedTooLarge { limit }) => assert_eq!(limit, 64 * 1024),
            other => {
                panic!("expected DecompressedTooLarge for chunk_size={chunk_size}, got {other:?}")
            }
        }
        assert!(
            decoder.decompressed_bytes() <= 64 * 1024,
            "must never exceed max_decompressed_bytes"
        );
    }
}

#[test]
fn callback_error_aborts_and_poisons_decoder() {
    let bam = include_bytes!("../../bam-stats/fixtures/sample.bam");
    let mut decoder = PushBamDecoder::new(Limits::default());
    let mut seen = 0usize;
    let mut cb = |_: &BamHeader, _: &BamRecordBuf| -> Result<(), &'static str> {
        seen += 1;
        if seen == 2 {
            return Err("stop_at_second");
        }
        Ok(())
    };

    let err = decoder.push(bam, &mut cb).unwrap_err();
    match err {
        PushBamError::Callback("stop_at_second") => {}
        other => panic!("expected callback error, got {other:?}"),
    }
    assert_eq!(seen, 2);

    // Subsequent calls fail cleanly instead of corrupting state.
    let mut noop = |_: &BamHeader, _: &BamRecordBuf| -> Result<(), ()> { Ok(()) };
    assert!(decoder.push(&[], &mut noop).is_err());
    assert!(decoder.finish(&mut noop).is_err());
}

#[test]
fn compacts_decompressed_buffer_across_large_multi_block_bam_stream() {
    // Generate >256 KiB of uncompressed BAM records across many BGZF members
    // to exercise DecompSink shifting/compaction and COMPRESSED_FEED_STEP splitting.
    let header_text = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000000\n";
    let mut records = Vec::new();
    for i in 0..1_600u32 {
        let name = format!("read_{i:05}\0");
        records.push(build_record(
            0,
            (i * 10) as i32,
            name.as_bytes(),
            60,
            &[(100u32 << 4)],
            FLAG_PAIRED | FLAG_PROPER_PAIR | FLAG_READ1,
            100,
            b"NM\x43\x00AS\x43\x64",
        ));
    }
    let raw = build_raw_bam(header_text, &[(b"chr1\0", 1_000_000)], &records);
    assert!(raw.len() > 256 * 1024);

    let bgzf = multi_member_gzip(&raw, 4096, true);
    assert_parity_all_chunks("large_multi_block_bgzf", &bgzf, Limits::default(), true);
}

#[test]
fn rejects_corrupt_middle_and_final_bgzf_members_and_header_record_limits() {
    let raw = build_raw_bam(
        b"@HD\tVN:1.6\n",
        &[(b"chr1\0", 500)],
        &[
            build_record(0, 10, b"r0\0", 60, &[4 << 4], 0, 4, &[]),
            build_record(0, 20, b"r1\0", 60, &[4 << 4], 0, 4, &[]),
        ],
    );

    // 3 concatenated members: corrupt CRC of middle member (member 1).
    let split1 = raw.len() / 3;
    let split2 = (raw.len() * 2) / 3;
    let m0 = gzip_member(&raw[..split1]);
    let mut m1 = gzip_member(&raw[split1..split2]);
    let m1_len = m1.len();
    m1[m1_len - 6] ^= 0x55;
    let m2 = gzip_member(&raw[split2..]);
    let mut bad_mid = Vec::new();
    bad_mid.extend_from_slice(&m0);
    bad_mid.extend_from_slice(&m1);
    bad_mid.extend_from_slice(&m2);
    bad_mid.extend_from_slice(&BGZF_EOF_BLOCK);
    assert_parity_all_chunks("bad_middle_member_crc", &bad_mid, Limits::default(), false);

    // Corrupt CRC of the final BGZF EOF block itself.
    let mut bad_eof = multi_member_gzip(&raw, 60, true);
    let eof_len = bad_eof.len();
    bad_eof[eof_len - 5] ^= 0x01;
    assert_parity_all_chunks("bad_eof_block_crc", &bad_eof, Limits::default(), false);

    // Header limits parity.
    let valid_gz = gzip_member(&raw);
    let lim_text = Limits {
        max_header_text_bytes: 4,
        ..Limits::default()
    };
    assert_parity_all_chunks("header_text_too_large", &valid_gz, lim_text, false);

    let lim_refs = Limits {
        max_references: 0,
        ..Limits::default()
    };
    assert_parity_all_chunks("too_many_references", &valid_gz, lim_refs, false);

    let lim_ref_name = Limits {
        max_ref_name_bytes: 3,
        ..Limits::default()
    };
    assert_parity_all_chunks("ref_name_too_long", &valid_gz, lim_ref_name, false);

    // Invalid reference names (missing NUL, interior NUL, invalid UTF-8).
    let no_nul_ref = gzip_member(&build_raw_bam(b"", &[(b"chr1", 100)], &[]));
    let int_nul_ref = gzip_member(&build_raw_bam(b"", &[(b"ch\0r1\0", 100)], &[]));
    let bad_utf8_ref = gzip_member(&build_raw_bam(b"", &[(&[0xff, 0xfe, 0x00], 100)], &[]));
    assert_parity_all_chunks("ref_missing_nul", &no_nul_ref, Limits::default(), false);
    assert_parity_all_chunks("ref_interior_nul", &int_nul_ref, Limits::default(), false);
    assert_parity_all_chunks("ref_invalid_utf8", &bad_utf8_ref, Limits::default(), false);

    // Invalid record framing: block_size < 32 and missing NUL in read name.
    let mut tiny_block_raw = build_raw_bam(b"", &[(b"chr1\0", 100)], &[]);
    tiny_block_raw.extend_from_slice(&16u32.to_le_bytes());
    tiny_block_raw.extend_from_slice(&[0u8; 16]);
    let tiny_block_gz = gzip_member(&tiny_block_raw);
    assert_parity_all_chunks("block_size_lt_32", &tiny_block_gz, Limits::default(), false);

    let bad_qname_raw = build_raw_bam(
        b"",
        &[(b"chr1\0", 100)],
        &[build_record(0, 0, b"no_nul", 60, &[], 0, 0, &[])],
    );
    let bad_qname_gz = gzip_member(&bad_qname_raw);
    assert_parity_all_chunks(
        "read_name_missing_nul",
        &bad_qname_gz,
        Limits::default(),
        false,
    );
}
