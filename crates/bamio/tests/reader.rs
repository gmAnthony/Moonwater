//! Comprehensive conformance, CIGAR/CG:B:I, 4-bit SEQ, SAMv1 §4.2.4 auxiliary tag,
//! BGZF EOF, limit, chunking-invariance, and PHI-safety tests for `moonwater-bamio`.

use std::io::{self, Read};

use flate2::write::GzEncoder;
use flate2::Compression;
use moonwater_bamio::{
    AuxValue, BamReader, BamRecordBuf, CigarOp, Limits, BGZF_EOF_BLOCK, FLAG_DUPLICATE,
    FLAG_MATE_REVERSE, FLAG_MATE_UNMAPPED, FLAG_PAIRED, FLAG_PROPER_PAIR, FLAG_QC_FAIL, FLAG_READ1,
    FLAG_READ2, FLAG_REVERSE, FLAG_SECONDARY, FLAG_SUPPLEMENTARY, FLAG_UNMAPPED, SEQ_DECODE_TABLE,
};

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

struct FailingReader {
    prefix: Vec<u8>,
    pos: usize,
}

impl Read for FailingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.prefix.len() {
            let n = (self.prefix.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.prefix[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "simulated read failure",
        ))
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
fn build_record_full(
    ref_id: i32,
    pos: i32,
    read_name: &[u8],
    mapq: u8,
    bin: u16,
    cigar: &[u32],
    flag: u16,
    seq_packed: &[u8],
    l_seq: u32,
    qual: &[u8],
    next_ref_id: i32,
    next_pos: i32,
    tlen: i32,
    aux: &[u8],
) -> Vec<u8> {
    assert_eq!(seq_packed.len(), (l_seq as usize).div_ceil(2));
    assert_eq!(qual.len(), l_seq as usize);
    let mut rec = Vec::new();
    rec.extend_from_slice(&ref_id.to_le_bytes());
    rec.extend_from_slice(&pos.to_le_bytes());
    rec.push(read_name.len() as u8);
    rec.push(mapq);
    rec.extend_from_slice(&bin.to_le_bytes());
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
    rec.extend_from_slice(seq_packed);
    rec.extend_from_slice(qual);
    rec.extend_from_slice(aux);
    rec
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
    let seq = vec![0x11u8; (l_seq as usize).div_ceil(2)];
    let qual = vec![30u8; l_seq as usize];
    build_record_full(
        ref_id,
        pos,
        read_name,
        mapq,
        4680,
        cigar,
        flag,
        &seq,
        l_seq,
        &qual,
        next_ref_id,
        next_pos,
        tlen,
        aux,
    )
}

#[test]
fn parses_header_records_flags_and_reuses_buffer() {
    let hdr = b"@HD\tVN:1.6\tSO:coordinate\r\n@SQ\tSN:chr1\tLN:1000\r\n@SQ\tSN:chr2\tLN:2000\r\n";
    let r0 = build_record(
        0,
        99,
        b"read_one\x00",
        60,
        &[4 << 4, (1 << 4) | 1, (3 << 4) | 7],
        FLAG_PAIRED | FLAG_PROPER_PAIR | FLAG_READ1 | FLAG_MATE_REVERSE,
        8,
        0,
        250,
        159,
        &[],
    );
    let r1 = build_record(
        1,
        500,
        b"read_two\x00",
        0,
        &[(2 << 4) | 5, (3 << 4) | 8],
        FLAG_PAIRED | FLAG_REVERSE | FLAG_READ2 | FLAG_SECONDARY | FLAG_QC_FAIL | FLAG_DUPLICATE,
        3,
        -1,
        -1,
        0,
        &[],
    );
    let r2 = build_record(
        -1,
        -1,
        b"unplaced\x00",
        255,
        &[],
        FLAG_UNMAPPED | FLAG_MATE_UNMAPPED | FLAG_SUPPLEMENTARY,
        0,
        -1,
        -1,
        0,
        &[],
    );

    let bam = gzip_raw_bam(
        &build_raw_bam(
            hdr,
            &[(b"chr1\x00", 1000), (b"chr2\x00", 2000)],
            &[r0, r1, r2],
        ),
        true,
    );

    // Run through 1-byte chunked reader to verify chunking invariance.
    let mut reader =
        BamReader::new(OneByteReader { data: &bam, pos: 0 }, Limits::default()).unwrap();
    assert_eq!(reader.header().header_text_bytes, hdr.len() as u64);
    assert_eq!(reader.header().sort_order.as_deref(), Some("coordinate"));
    assert_eq!(reader.header().references.len(), 2);
    assert_eq!(reader.header().references[0].name, "chr1");
    assert_eq!(reader.header().references[0].length, 1000);
    assert_eq!(reader.header().references[1].name, "chr2");
    assert_eq!(reader.header().references[1].length, 2000);

    let mut rec = BamRecordBuf::new();

    assert!(reader.next_record(&mut rec).unwrap());
    assert_eq!(rec.record_index(), 0);
    assert_eq!(rec.ref_id(), 0);
    assert_eq!(rec.pos(), 99);
    assert_eq!(rec.mapq(), 60);
    assert_eq!(rec.bin(), 4680);
    assert_eq!(rec.l_seq(), 8);
    assert_eq!(rec.next_ref_id(), 0);
    assert_eq!(rec.next_pos(), 250);
    assert_eq!(rec.tlen(), 159);
    assert_eq!(rec.read_name_bytes(), b"read_one");
    assert!(rec.is_paired());
    assert!(rec.is_proper_pair());
    assert!(!rec.is_unmapped());
    assert!(!rec.is_mate_unmapped());
    assert!(!rec.is_reverse());
    assert!(rec.is_mate_reverse());
    assert!(rec.is_read1());
    assert!(!rec.is_read2());
    assert!(!rec.is_secondary());
    assert!(!rec.is_qc_fail());
    assert!(!rec.is_duplicate());
    assert!(!rec.is_supplementary());
    assert!(rec.is_primary());
    assert_eq!(rec.cigar_words().len(), 3);
    let ops: Vec<(CigarOp, u32)> = rec.effective_cigar_ops().unwrap().collect();
    assert_eq!(
        ops,
        vec![(CigarOp::Match, 4), (CigarOp::Ins, 1), (CigarOp::Equal, 3)]
    );

    assert!(reader.next_record(&mut rec).unwrap());
    assert_eq!(rec.record_index(), 1);
    assert_eq!(rec.ref_id(), 1);
    assert_eq!(rec.pos(), 500);
    assert_eq!(rec.read_name_bytes(), b"read_two");
    assert!(rec.is_reverse());
    assert!(rec.is_read2());
    assert!(rec.is_secondary());
    assert!(rec.is_qc_fail());
    assert!(rec.is_duplicate());
    assert!(!rec.is_primary());
    let ops: Vec<(CigarOp, u32)> = rec.effective_cigar_ops().unwrap().collect();
    assert_eq!(ops, vec![(CigarOp::HardClip, 2), (CigarOp::Diff, 3)]);

    assert!(reader.next_record(&mut rec).unwrap());
    assert_eq!(rec.record_index(), 2);
    assert_eq!(rec.ref_id(), -1);
    assert_eq!(rec.pos(), -1);
    assert_eq!(rec.mapq(), 255);
    assert_eq!(rec.l_seq(), 0);
    assert!(rec.is_unmapped());
    assert!(rec.is_mate_unmapped());
    assert!(rec.is_supplementary());
    assert!(!rec.is_primary());
    assert!(rec.seq_packed().is_empty());
    assert!(rec.qual_bytes().is_empty());
    assert_eq!(rec.seq_base(0), b'N');

    assert!(!reader.next_record(&mut rec).unwrap());
    // Repeated next_record after EOF stays cleanly at false.
    assert!(!reader.next_record(&mut rec).unwrap());
    assert!(reader.finish(true).unwrap());
}

#[test]
fn decodes_all_16_samv1_4bit_sequence_nibbles_and_odd_length() {
    // Pack all 16 nibbles 0x0..=0xF into 8 bytes, plus 1 extra nibble (odd l_seq = 17).
    let mut seq_packed = Vec::new();
    for pair in 0..8u8 {
        let hi = pair * 2;
        let lo = pair * 2 + 1;
        seq_packed.push((hi << 4) | lo);
    }
    seq_packed.push(0x80); // 17th base: high nibble 8 = 'T', low nibble padding 0
    let qual: Vec<u8> = (0..17).collect();
    let rec = build_record_full(
        0,
        0,
        b"seq17\x00",
        60,
        4680,
        &[(17 << 4)],
        0,
        &seq_packed,
        17,
        &qual,
        -1,
        -1,
        0,
        &[],
    );
    let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\x00", 100)], &[rec]), true);
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let mut buf = BamRecordBuf::default();
    assert!(reader.next_record(&mut buf).unwrap());
    assert_eq!(buf.seq_packed(), seq_packed.as_slice());
    assert_eq!(buf.qual_bytes(), qual.as_slice());

    for (i, &expected) in SEQ_DECODE_TABLE.iter().enumerate() {
        assert_eq!(buf.seq_base(i), expected, "nibble {i} mismatch");
    }
    assert_eq!(buf.seq_base(16), b'T');
    // Out-of-bounds query index returns 'N' safely without panicking.
    assert_eq!(buf.seq_base(17), b'N');
    assert_eq!(buf.seq_base(999), b'N');
}

#[test]
fn decodes_all_samv1_aux_types_including_mm_and_ml_and_rejects_malformed() {
    let mut aux = Vec::new();
    // A: Char
    aux.extend_from_slice(b"XAA!");
    // c: i8 (-42)
    aux.extend_from_slice(b"Xcc");
    aux.push((-42i8) as u8);
    // C: u8 (200)
    aux.extend_from_slice(b"XCC");
    aux.push(200u8);
    // s: i16 (-1234)
    aux.extend_from_slice(b"Xss");
    aux.extend_from_slice(&(-1234i16).to_le_bytes());
    // S: u16 (54321)
    aux.extend_from_slice(b"XSS");
    aux.extend_from_slice(&54321u16.to_le_bytes());
    // i: i32 (-100000)
    aux.extend_from_slice(b"Xii");
    aux.extend_from_slice(&(-100000i32).to_le_bytes());
    // I: u32 (u32::MAX)
    aux.extend_from_slice(b"XII");
    aux.extend_from_slice(&u32::MAX.to_le_bytes());
    // f: f32 (1.5)
    aux.extend_from_slice(b"Xff");
    aux.extend_from_slice(&1.5f32.to_le_bytes());
    // Z: MM:Z:C+m?,0,2,1;
    aux.extend_from_slice(b"MMZC+m?,0,2,1;\x00");
    // H: hex string
    aux.extend_from_slice(b"XHHDEADBEEF\x00");
    // B:c (ArrayI8)
    aux.extend_from_slice(b"B1Bc");
    aux.extend_from_slice(&2u32.to_le_bytes());
    aux.extend_from_slice(&[(-1i8) as u8, 7u8]);
    // B:C (ArrayU8 -> ML:B:C)
    aux.extend_from_slice(b"MLBC");
    aux.extend_from_slice(&3u32.to_le_bytes());
    aux.extend_from_slice(&[250u8, 12u8, 200u8]);
    // B:s (ArrayI16)
    aux.extend_from_slice(b"B2Bs");
    aux.extend_from_slice(&2u32.to_le_bytes());
    aux.extend_from_slice(&(-5i16).to_le_bytes());
    aux.extend_from_slice(&10i16.to_le_bytes());
    // B:S (ArrayU16)
    aux.extend_from_slice(b"B3BS");
    aux.extend_from_slice(&1u32.to_le_bytes());
    aux.extend_from_slice(&60000u16.to_le_bytes());
    // B:i (ArrayI32)
    aux.extend_from_slice(b"B4Bi");
    aux.extend_from_slice(&2u32.to_le_bytes());
    aux.extend_from_slice(&(-777i32).to_le_bytes());
    aux.extend_from_slice(&888i32.to_le_bytes());
    // B:I (ArrayU32)
    aux.extend_from_slice(b"B5BI");
    aux.extend_from_slice(&2u32.to_le_bytes());
    aux.extend_from_slice(&100u32.to_le_bytes());
    aux.extend_from_slice(&u32::MAX.to_le_bytes());
    // B:f (ArrayF32)
    aux.extend_from_slice(b"B6Bf");
    aux.extend_from_slice(&2u32.to_le_bytes());
    aux.extend_from_slice(&0.25f32.to_le_bytes());
    aux.extend_from_slice(&(-2.5f32).to_le_bytes());

    let rec = build_record(
        0,
        10,
        b"mod_read\x00",
        60,
        &[(4 << 4)],
        0,
        4,
        -1,
        -1,
        0,
        &aux,
    );
    let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\x00", 100)], &[rec]), true);

    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let mut buf = BamRecordBuf::default();
    assert!(reader.next_record(&mut buf).unwrap());
    assert_eq!(buf.aux_bytes(), aux.as_slice());

    let fields: Vec<_> = buf.aux_iter().map(|r| r.unwrap()).collect();
    assert_eq!(fields.len(), 17);
    assert_eq!(fields[0].tag, *b"XA");
    assert_eq!(fields[0].value, AuxValue::Char(b'!'));
    assert_eq!(fields[1].value, AuxValue::Int(-42));
    assert_eq!(fields[2].value, AuxValue::Int(200));
    assert_eq!(fields[3].value, AuxValue::Int(-1234));
    assert_eq!(fields[4].value, AuxValue::Int(54321));
    assert_eq!(fields[5].value, AuxValue::Int(-100000));
    assert_eq!(fields[6].value, AuxValue::Int(i64::from(u32::MAX)));
    assert_eq!(fields[7].value, AuxValue::Float(1.5));
    assert_eq!(fields[8].tag, *b"MM");
    assert_eq!(fields[8].value.as_str(), Some("C+m?,0,2,1;"));
    assert_eq!(fields[9].tag, *b"XH");
    assert_eq!(fields[9].value, AuxValue::Hex(b"DEADBEEF"));
    assert_eq!(
        fields[10].value.iter_i8().unwrap().collect::<Vec<_>>(),
        vec![-1i8, 7]
    );
    assert_eq!(fields[11].tag, *b"ML");
    assert_eq!(fields[11].value.as_u8_array(), Some(&[250u8, 12, 200][..]));
    assert_eq!(
        fields[12].value.iter_i16().unwrap().collect::<Vec<_>>(),
        vec![-5i16, 10]
    );
    assert_eq!(
        fields[13].value.iter_u16().unwrap().collect::<Vec<_>>(),
        vec![60000u16]
    );
    assert_eq!(
        fields[14].value.iter_i32().unwrap().collect::<Vec<_>>(),
        vec![-777i32, 888]
    );
    assert_eq!(
        fields[15].value.iter_u32().unwrap().collect::<Vec<_>>(),
        vec![100u32, u32::MAX]
    );
    assert_eq!(
        fields[16].value.iter_f32().unwrap().collect::<Vec<_>>(),
        vec![0.25f32, -2.5]
    );

    // Malformed aux variants must fail closed with InvalidAuxData and stop iterating.
    for bad_aux in [
        b"AB" as &[u8],                          // < 3 bytes
        b"XAA",                                  // truncated Char
        b"Xsi\x01",                              // truncated i32
        b"XXZno_nul",                            // missing NUL on Z
        b"XXHdead",                              // missing NUL on H
        b"XXBC\x01\x00",                         // truncated B header
        b"XXBQ\x00\x00\x00\x00",                 // unknown B subtype 'Q'
        b"XXBI\xff\xff\xff\xff\x01\x02\x03\x04", // count * 4 overflows / exceeds len
        b"XX?",                                  // unknown val_type
    ] {
        let rec = build_record(0, 0, b"bad\x00", 60, &[(4 << 4)], 0, 4, -1, -1, 0, bad_aux);
        let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\x00", 100)], &[rec]), true);
        let mut r = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
        let mut b = BamRecordBuf::default();
        assert!(r.next_record(&mut b).unwrap());
        let mut it = b.aux_iter();
        let err = it.next().unwrap().unwrap_err();
        assert_eq!(err.kind_name(), "invalid_aux_data");
        assert_eq!(err.record_index(), Some(0));
        assert!(it.next().is_none(), "iterator must stop after error");
    }
}

#[test]
fn resolves_samv1_cg_long_cigar_and_handles_fallback_and_errors() {
    let mut aux = Vec::new();
    aux.extend_from_slice(b"RGZgrp1\x00");
    aux.extend_from_slice(b"CGBI");
    aux.extend_from_slice(&3u32.to_le_bytes());
    aux.extend_from_slice(&(5u32 << 4).to_le_bytes()); // 5M
    aux.extend_from_slice(&((2u32 << 4) | 1).to_le_bytes()); // 2I
    aux.extend_from_slice(&((3u32 << 4) | 2).to_le_bytes()); // 3D

    let cg_rec = build_record(
        0,
        10,
        b"long_cg\x00",
        60,
        &[(10 << 4) | 4, (100 << 4) | 3],
        0,
        10,
        -1,
        -1,
        0,
        &aux,
    );
    // Sentinel without CG:B,I falls back to inline ops.
    let fallback_rec = build_record(
        0,
        10,
        b"no_cg\x00",
        60,
        &[(10 << 4) | 4, (100 << 4) | 3],
        0,
        10,
        -1,
        -1,
        0,
        b"RGZgrp1\x00",
    );
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 1000)], &[cg_rec, fallback_rec]),
        true,
    );

    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let mut buf = BamRecordBuf::default();

    assert!(reader.next_record(&mut buf).unwrap());
    assert!(buf.is_cg_sentinel());
    let ops: Vec<_> = buf.effective_cigar_ops().unwrap().collect();
    assert_eq!(
        ops,
        vec![(CigarOp::Match, 5), (CigarOp::Ins, 2), (CigarOp::Del, 3)]
    );

    assert!(reader.next_record(&mut buf).unwrap());
    assert!(buf.is_cg_sentinel());
    let ops: Vec<_> = buf.effective_cigar_ops().unwrap().collect();
    assert_eq!(ops, vec![(CigarOp::SoftClip, 10), (CigarOp::RefSkip, 100)]);

    // Invalid CIGAR op inside CG:B,I fails closed with invalid_cigar_op.
    let mut bad_cg_aux = Vec::new();
    bad_cg_aux.extend_from_slice(b"CGBI");
    bad_cg_aux.extend_from_slice(&1u32.to_le_bytes());
    bad_cg_aux.extend_from_slice(&((5u32 << 4) | 11).to_le_bytes());
    let bad_cg_rec = build_record(
        0,
        10,
        b"bad_cg_op\x00",
        60,
        &[(10 << 4) | 4, (100 << 4) | 3],
        0,
        10,
        -1,
        -1,
        0,
        &bad_cg_aux,
    );
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 1000)], &[bad_cg_rec]),
        true,
    );
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    assert!(reader.next_record(&mut buf).unwrap());
    let err = buf.effective_cigar_ops().unwrap_err();
    assert_eq!(err.kind_name(), "invalid_cigar_op");
    assert_eq!(err.record_index(), Some(0));
}

#[test]
fn detects_bgzf_eof_both_after_drain_and_header_only() {
    let raw = build_raw_bam(b"", &[(b"chr1\x00", 100)], &[]);
    let with_eof = gzip_raw_bam(&raw, true);
    let without_eof = gzip_raw_bam(&raw, false);

    // Header-only finish without calling next_record still drains and sees BGZF EOF.
    let r = BamReader::new(with_eof.as_slice(), Limits::default()).unwrap();
    assert!(r.finish(true).unwrap());

    let r = BamReader::new(without_eof.as_slice(), Limits::default()).unwrap();
    assert!(!r.finish(false).unwrap());

    let r = BamReader::new(without_eof.as_slice(), Limits::default()).unwrap();
    let err = r.finish(true).unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn rejects_all_malformed_inputs_and_preserves_phi_safety() {
    // 1. Magic errors
    for input in [
        b"" as &[u8],
        b"@HD\tVN:1.6\n",
        b"CRAM\x03\x00\x00\x00",
        b"BAM\x01\x00\x00\x00\x00\x00\x00\x00\x00",
        b"hello world",
    ] {
        let err = BamReader::new(input, Limits::default()).err().unwrap();
        assert_eq!(err.kind_name(), "invalid_bam_magic");
    }

    // Truncated 2-byte gzip prefix
    let err = BamReader::new(&[0x1f, 0x8b][..], Limits::default())
        .err()
        .unwrap();
    assert_eq!(err.kind_name(), "invalid_gzip");

    // Valid gzip wrapping non-BAM payload
    let gz_sam = gzip_raw_bam(b"@HD\tVN:1.6\n", false);
    let err = BamReader::new(gz_sam.as_slice(), Limits::default())
        .err()
        .unwrap();
    assert_eq!(err.kind_name(), "invalid_bam_magic");

    // Truncated BAM header
    let trunc_hdr = gzip_raw_bam(b"BAM\x01\x10\x00", false);
    let err = BamReader::new(trunc_hdr.as_slice(), Limits::default())
        .err()
        .unwrap();
    assert_eq!(err.kind_name(), "truncated_bam_header");

    // Invalid reference names (l_name < 2, missing NUL, interior NUL, invalid UTF-8)
    for bad_ref_name in [
        b"\x00" as &[u8],
        b"PATIENT_REF_SECRET",
        b"chr\x001\x00",
        &[0xff, 0xfe, 0x00],
    ] {
        let bam = gzip_raw_bam(&build_raw_bam(b"", &[(bad_ref_name, 100)], &[]), true);
        let err = BamReader::new(bam.as_slice(), Limits::default())
            .err()
            .unwrap();
        assert_eq!(err.kind_name(), "invalid_ref_name");
        assert!(!err.to_string().contains("PATIENT_REF_SECRET"));
    }

    // Out-of-range ref_id and next_ref_id (PHI-safe!)
    let phi_qname = b"PATIENT_QNAME_SECRET_42\x00";
    let bad_ref = build_record(3, 0, phi_qname, 60, &[(4 << 4)], 0, 4, -1, -1, 0, &[]);
    let bam = gzip_raw_bam(
        &build_raw_bam(
            b"@CO\tPATIENT_HDR_SECRET\n",
            &[(b"chr1\x00", 100)],
            &[bad_ref],
        ),
        true,
    );
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let mut buf = BamRecordBuf::default();
    let err = reader.next_record(&mut buf).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_ref_id");
    assert_eq!(err.record_index(), Some(0));
    assert!(!err.to_string().contains("PATIENT_QNAME_SECRET_42"));
    assert!(!err.to_string().contains("PATIENT_HDR_SECRET"));

    let bad_next_ref = build_record(0, 0, phi_qname, 60, &[(4 << 4)], 0, 4, -2, -1, 0, &[]);
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 100)], &[bad_next_ref]),
        true,
    );
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let err = reader.next_record(&mut buf).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_ref_id");

    // Invalid read name (l_read_name == 0 and missing trailing NUL)
    let mut zero_rn = build_record(0, 0, b"x\x00", 60, &[], 0, 0, -1, -1, 0, &[]);
    zero_rn[8] = 0;
    let bam = gzip_raw_bam(&build_raw_bam(b"", &[(b"chr1\x00", 100)], &[zero_rn]), true);
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let err = reader.next_record(&mut buf).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_read_name");

    let no_nul_rn = build_record(0, 0, b"SECRET_NO_NUL", 60, &[], 0, 0, -1, -1, 0, &[]);
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 100)], &[no_nul_rn]),
        true,
    );
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let err = reader.next_record(&mut buf).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_read_name");
    assert!(!err.to_string().contains("SECRET_NO_NUL"));

    // Invalid record framing: block_size < 32
    let mut raw_small_bs = build_raw_bam(b"", &[(b"chr1\x00", 100)], &[]);
    raw_small_bs.extend_from_slice(&16u32.to_le_bytes());
    let bam = gzip_raw_bam(&raw_small_bs, true);
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let err = reader.next_record(&mut buf).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_record_framing");

    // Lying huge block_size (2 GiB) in tiny file -> truncated_bam_record without OOM!
    let mut raw_lying = build_raw_bam(b"", &[(b"chr1\x00", 100)], &[]);
    raw_lying.extend_from_slice(&(2u32 * 1024 * 1024 * 1024).to_le_bytes());
    let tiny_rec = build_record(0, 0, b"r\x00", 60, &[], 0, 0, -1, -1, 0, &[]);
    raw_lying.extend_from_slice(&tiny_rec);
    let bam = gzip_raw_bam(&raw_lying, true);
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let err = reader.next_record(&mut buf).unwrap_err();
    assert_eq!(err.kind_name(), "truncated_bam_record");
    assert_eq!(err.record_index(), Some(0));

    // Invalid CIGAR op == 9
    let bad_cigar = build_record(0, 0, phi_qname, 60, &[(4 << 4) | 9], 0, 4, -1, -1, 0, &[]);
    let bam = gzip_raw_bam(
        &build_raw_bam(b"", &[(b"chr1\x00", 100)], &[bad_cigar]),
        true,
    );
    let mut reader = BamReader::new(bam.as_slice(), Limits::default()).unwrap();
    let err = reader.next_record(&mut buf).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_cigar_op");
    assert!(!err.to_string().contains("PATIENT_QNAME_SECRET_42"));
}

#[test]
fn enforces_all_limits_and_propagates_io_errors() {
    let raw = build_raw_bam(
        b"@HD\tVN:1.6\tSO:unsorted\n",
        &[(b"chr1\x00", 100), (b"chr2\x00", 200)],
        &[build_record(
            0,
            0,
            b"r1\x00",
            60,
            &[(4 << 4)],
            0,
            4,
            -1,
            -1,
            0,
            &[],
        )],
    );
    let bam = gzip_raw_bam(&raw, true);

    // max_decompressed_bytes
    let err = BamReader::new(bam.as_slice(), Limits::new(16))
        .err()
        .unwrap();
    assert_eq!(err.kind_name(), "decompressed_too_large");
    assert!(err.is_limit());
    assert_eq!(err.exit_code(), 4);

    // max_header_text_bytes
    let err = BamReader::new(
        bam.as_slice(),
        Limits {
            max_header_text_bytes: 8,
            ..Limits::default()
        },
    )
    .err()
    .unwrap();
    assert_eq!(err.kind_name(), "header_text_too_large");
    assert!(err.is_limit());
    assert_eq!(err.exit_code(), 4);

    // max_references
    let err = BamReader::new(
        bam.as_slice(),
        Limits {
            max_references: 1,
            ..Limits::default()
        },
    )
    .err()
    .unwrap();
    assert_eq!(err.kind_name(), "too_many_references");
    assert!(err.is_limit());
    assert_eq!(err.exit_code(), 4);

    // max_ref_name_bytes
    let err = BamReader::new(
        bam.as_slice(),
        Limits {
            max_ref_name_bytes: 3,
            ..Limits::default()
        },
    )
    .err()
    .unwrap();
    assert_eq!(err.kind_name(), "ref_name_too_long");
    assert!(err.is_limit());
    assert_eq!(err.exit_code(), 4);

    // Underlying I/O error mid-stream must be reported as io_error (exit 1), not invalid_gzip!
    let failing = FailingReader {
        prefix: bam[..10].to_vec(),
        pos: 0,
    };
    let err = BamReader::new(failing, Limits::default()).err().unwrap();
    assert_eq!(err.kind_name(), "io_error");
    assert_eq!(err.exit_code(), 1);
}
