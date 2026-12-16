//! Adversarial parser robustness and streaming chunk-boundary invariance tests
//! for `moonwater-bamio` (`BamReader` pull parser & `PushBamDecoder` push parser).
//!
//! Covers:
//! - Deterministic SplitMix64 random, truncated, and bit-flipped BAM/BGZF fuzzing
//! - Malformed BGZF headers, corrupted CRCs/ISIZE trailers, and gzip bombs
//! - Huge declared `l_text`, `n_ref`, `l_name`, `block_size`, `l_seq`, `n_cigar_op`
//! - Malformed `MM`/`ML` and `CG:B,I` auxiliary tag encodings
//! - Exact chunk-boundary invariance (`1`, `3`, `7`, `64`, `4096` byte chunks)
//!   between `PushBamDecoder` and pull `BamReader` across real BAM fixtures.

#![forbid(unsafe_code)]

use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;
use moonwater_bamio::{
    AuxValue, BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, Limits, PushBamDecoder,
    PushBamError, BGZF_EOF_BLOCK,
};

/// Deterministic SplitMix64 PRNG (zero external dependencies).
#[derive(Clone, Copy)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper_exclusive
        }
    }

    fn fill_bytes(&mut self, buf: &mut [u8]) {
        let mut i = 0;
        while i < buf.len() {
            let word = self.next_u64().to_le_bytes();
            let take = (buf.len() - i).min(8);
            buf[i..i + take].copy_from_slice(&word[..take]);
            i += take;
        }
    }
}

fn gzip_compress(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).expect("in-memory gzip write");
    enc.finish().expect("in-memory gzip finish")
}

fn bgzf_wrap_raw_bam(raw: &[u8], append_eof: bool) -> Vec<u8> {
    let mut out = gzip_compress(raw);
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
fn build_record_body(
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

/// Exercise all record accessors (including CIGAR, CG tag, sequence bases, and aux iterator)
/// on a parsed `BamRecordBuf` to ensure none of them can panic on adversarial records.
fn exercise_record_accessors(rec: &BamRecordBuf) {
    let _ = rec.record_index();
    let _ = rec.ref_id();
    let _ = rec.pos();
    let _ = rec.mapq();
    let _ = rec.bin();
    let _ = rec.flag();
    let _ = rec.l_seq();
    let _ = rec.next_ref_id();
    let _ = rec.next_pos();
    let _ = rec.tlen();
    let _ = rec.read_name_bytes();
    let _ = rec.cigar_words();
    let _ = rec.is_cg_sentinel();
    if let Ok(iter) = rec.effective_cigar_ops() {
        for _op in iter {}
    }
    let l_seq = rec.l_seq() as usize;
    let check_bases = l_seq.min(64);
    for i in 0..check_bases {
        let _ = rec.seq_base(i);
    }
    if l_seq > 0 {
        let _ = rec.seq_base(l_seq - 1);
    }
    let _ = rec.qual_bytes();
    let _ = rec.aux_bytes();
    for field in rec.aux_iter().flatten() {
        let _ = field.tag;
        match field.value {
            AuxValue::Char(_) | AuxValue::Int(_) | AuxValue::Float(_) => {}
            AuxValue::String(s) => {
                let _ = s.len();
                let _ = field.value.as_str();
            }
            AuxValue::Hex(h) => {
                let _ = h.len();
                let _ = field.value.as_bytes();
            }
            AuxValue::ArrayI8(_)
            | AuxValue::ArrayU8(_)
            | AuxValue::ArrayI16(_)
            | AuxValue::ArrayU16(_)
            | AuxValue::ArrayI32(_)
            | AuxValue::ArrayU32(_)
            | AuxValue::ArrayF32(_) => {
                let _ = field.value.as_u8_array();
                if let Some(it) = field.value.iter_i8() {
                    let _ = it.take(32).count();
                }
                if let Some(it) = field.value.iter_i16() {
                    let _ = it.take(32).count();
                }
                if let Some(it) = field.value.iter_u16() {
                    let _ = it.take(32).count();
                }
                if let Some(it) = field.value.iter_i32() {
                    let _ = it.take(32).count();
                }
                if let Some(it) = field.value.iter_u32() {
                    let _ = it.take(32).count();
                }
                if let Some(it) = field.value.iter_f32() {
                    let _ = it.take(32).count();
                }
            }
        }
    }
}

/// Drive both `BamReader` (pull) and `PushBamDecoder` (push across chunk sizes)
/// on arbitrary bytes, exercising all record accessors and ensuring zero panics.
fn hammer_both_decoders(bytes: &[u8], limits: Limits, chunk_sizes: &[usize]) {
    // Pull BamReader
    for require_eof in [false, true] {
        if let Ok(mut reader) = BamReader::new(bytes, limits) {
            let _ = reader.header();
            let mut rec = BamRecordBuf::new();
            while let Ok(true) = reader.next_record(&mut rec) {
                exercise_record_accessors(&rec);
            }
            let _ = reader.finish(require_eof);
        }
    }

    // PushBamDecoder across requested chunk sizes
    for &chunk_size in chunk_sizes {
        let mut decoder = PushBamDecoder::with_require_bgzf_eof(limits, false);
        let mut on_rec = |_hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), ()> {
            exercise_record_accessors(rec);
            Ok(())
        };
        let mut failed = false;
        for chunk in bytes.chunks(chunk_size.max(1)) {
            if decoder.push(chunk, &mut on_rec).is_err() {
                failed = true;
                break;
            }
        }
        if !failed {
            let _ = decoder.finish(&mut on_rec);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CapturedRecord {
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
    aux_tags: Vec<Result<[u8; 2], &'static str>>,
}

impl CapturedRecord {
    fn from_buf(rec: &BamRecordBuf) -> Self {
        let effective_cigar = rec
            .effective_cigar_ops()
            .map(|it| it.collect())
            .map_err(|e| e.kind_name());
        let aux_tags = rec
            .aux_iter()
            .map(|res| res.map(|f| f.tag).map_err(|e| e.kind_name()))
            .collect();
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
            aux_tags,
        }
    }
}

type DecodedSummary = Result<(BamHeader, bool, Vec<CapturedRecord>), (&'static str, Option<u64>)>;

fn decode_pull(bytes: &[u8], limits: Limits, require_eof: bool) -> DecodedSummary {
    let mut reader =
        BamReader::new(bytes, limits).map_err(|e| (e.kind_name(), e.record_index()))?;
    let header = reader.header().clone();
    let mut rec = BamRecordBuf::new();
    let mut records = Vec::new();
    loop {
        match reader.next_record(&mut rec) {
            Ok(true) => records.push(CapturedRecord::from_buf(&rec)),
            Ok(false) => break,
            Err(e) => return Err((e.kind_name(), e.record_index())),
        }
    }
    let bgzf_eof = reader
        .finish(require_eof)
        .map_err(|e| (e.kind_name(), e.record_index()))?;
    Ok((header, bgzf_eof, records))
}

fn decode_push(
    bytes: &[u8],
    limits: Limits,
    require_eof: bool,
    chunk_size: usize,
) -> DecodedSummary {
    let mut decoder = PushBamDecoder::with_require_bgzf_eof(limits, require_eof);
    let mut records = Vec::new();
    let mut on_rec = |_hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), ()> {
        records.push(CapturedRecord::from_buf(rec));
        Ok(())
    };
    for chunk in bytes.chunks(chunk_size) {
        if let Err(PushBamError::Bam(e)) = decoder.push(chunk, &mut on_rec) {
            return Err((e.kind_name(), e.record_index()));
        }
    }
    match decoder.finish(&mut on_rec) {
        Ok((header, bgzf_eof)) => Ok((header, bgzf_eof, records)),
        Err(PushBamError::Bam(e)) => Err((e.kind_name(), e.record_index())),
        Err(PushBamError::Callback(())) => unreachable!(),
    }
}

#[test]
fn chunk_boundary_invariance_across_real_bam_fixtures() {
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
            "bam-depth/sample.bam",
            include_bytes!("../../bam-depth/fixtures/sample.bam"),
        ),
        (
            "bam-allele-counts/sample.bam",
            include_bytes!("../../bam-allele-counts/fixtures/sample.bam"),
        ),
    ];

    let limits = Limits::default();
    let chunk_sizes = [1usize, 3, 7, 64, 4096];

    for &(name, bytes) in fixtures {
        for require_eof in [false, true] {
            let pull = decode_pull(bytes, limits, require_eof);
            for &chunk_size in &chunk_sizes {
                let push = decode_push(bytes, limits, require_eof, chunk_size);
                assert_eq!(
                    push, pull,
                    "chunk-boundary mismatch on `{name}` (chunk_size={chunk_size}, require_eof={require_eof})"
                );
            }
        }
    }
}

#[test]
fn empty_and_every_prefix_truncation_never_panic() {
    let limits = Limits::new(1024 * 1024);

    // Empty input must fail cleanly on both pull and push.
    assert!(BamReader::new(&[][..], limits).is_err());
    let mut push = PushBamDecoder::new(limits);
    let mut cb = |_h: &BamHeader, _r: &BamRecordBuf| -> Result<(), ()> { Ok(()) };
    assert!(push.push(&[], &mut cb).is_ok());
    assert!(push.finish(&mut cb).is_err());

    // Exhaustive truncation of real BAM fixtures at every byte offset.
    let fixtures: &[(&str, &[u8])] = &[
        (
            "sample.bam",
            include_bytes!("../../bam-stats/fixtures/sample.bam"),
        ),
        (
            "sample-mods.bam",
            include_bytes!("../../bam-mod-pileup/fixtures/sample-mods.bam"),
        ),
    ];
    for &(label, full) in fixtures {
        for cut in 0..full.len() {
            let slice = &full[..cut];
            hammer_both_decoders(slice, limits, &[1, 7, 64]);
            let pull = decode_pull(slice, limits, true);
            let push_7 = decode_push(slice, limits, true, 7);
            assert!(
                pull.is_err(),
                "truncated `{label}` at {cut}/{} unexpectedly succeeded with require_eof=true",
                full.len()
            );
            assert_eq!(
                push_7.is_err(),
                pull.is_err(),
                "push/pull error status diverged on truncated `{label}` at {cut}"
            );
        }
    }
}

#[test]
fn deterministic_splitmix64_random_and_bitflipped_fuzz() {
    let mut rng = SplitMix64::new(0x5A17_BA30_CAFE_F00D);
    let limits = Limits {
        max_decompressed_bytes: 256 * 1024,
        max_references: 4096,
        max_ref_name_bytes: 4096,
        max_header_text_bytes: 64 * 1024,
        ..Limits::default()
    };

    // 1. Pure random byte blobs of varying sizes (including gzip-magic prefixed blobs).
    for case in 0..240 {
        let len = match case % 5 {
            0 => rng.next_usize(32),
            1 => rng.next_usize(128),
            2 => rng.next_usize(512),
            3 => rng.next_usize(1024),
            _ => rng.next_usize(2048),
        };
        let mut buf = vec![0u8; len];
        rng.fill_bytes(&mut buf);
        if case % 3 == 0 && buf.len() >= 4 {
            // Force BGZF/gzip magic prefix so the decoder enters header & inflate logic.
            buf[0] = 0x1f;
            buf[1] = 0x8b;
            buf[2] = 0x08;
            buf[3] = 0x04;
        }
        hammer_both_decoders(&buf, limits, &[1, 7, 64]);
    }

    // 2. Bit-flipped and byte-mutated copies of real BAM fixtures.
    let seeds: &[&[u8]] = &[
        include_bytes!("../../bam-stats/fixtures/sample.bam"),
        include_bytes!("../../bam-mod-pileup/fixtures/sample-mods.bam"),
        include_bytes!("../../bam-mod-pileup/fixtures/bad-mm.bam"),
        include_bytes!("../../bam-mod-pileup/fixtures/no-mods.bam"),
        include_bytes!("../../bam-depth/fixtures/sample.bam"),
        include_bytes!("../../bam-allele-counts/fixtures/sample.bam"),
    ];

    for (seed_idx, seed) in seeds.iter().enumerate() {
        for trial in 0..80 {
            let mut mutated = seed.to_vec();
            let mutations = 1 + (trial % 6);
            for _ in 0..mutations {
                let pos = rng.next_usize(mutated.len());
                match rng.next_usize(4) {
                    0 => {
                        let bit = 1u8 << (rng.next_u64() & 7);
                        mutated[pos] ^= bit;
                    }
                    1 => {
                        mutated[pos] = rng.next_u64() as u8;
                    }
                    2 => {
                        mutated[pos] = 0xff;
                    }
                    _ => {
                        mutated[pos] = 0x00;
                    }
                }
            }
            if (seed_idx + trial) % 7 == 0 && mutated.len() > 8 {
                let cut = rng.next_usize(mutated.len());
                mutated.truncate(cut);
            }
            hammer_both_decoders(&mutated, limits, &[1, 7, 64]);
        }
    }
}

#[test]
fn malformed_bgzf_headers_and_corrupted_crcs_rejected_cleanly() {
    let valid = include_bytes!("../../bam-stats/fixtures/sample.bam");
    let limits = Limits::new(1024 * 1024);

    // 1. Corrupt gzip/BGZF magic & header fields.
    let mut bad_magic = valid.to_vec();
    bad_magic[0] = 0x00;
    assert!(decode_pull(&bad_magic, limits, false).is_err());
    assert!(decode_push(&bad_magic, limits, false, 7).is_err());

    let mut bad_cm = valid.to_vec();
    bad_cm[2] = 0x09; // invalid compression method
    assert!(decode_pull(&bad_cm, limits, false).is_err());
    assert!(decode_push(&bad_cm, limits, false, 7).is_err());

    // 2. Corrupt BGZF FEXTRA subfield (SI1/SI2/SLEN/BSIZE) and reserved flag bits.
    let mut bad_flg = valid.to_vec();
    bad_flg[3] |= 0xE0; // reserved gzip flag bits
    hammer_both_decoders(&bad_flg, limits, &[1, 7, 64]);

    let mut bad_bsize_zero = valid.to_vec();
    // Standard BGZF header places BSIZE at bytes 16..18.
    if bad_bsize_zero.len() > 18 {
        bad_bsize_zero[16] = 0x00;
        bad_bsize_zero[17] = 0x00;
        hammer_both_decoders(&bad_bsize_zero, limits, &[1, 7, 64]);
    }

    let mut bad_bsize_max = valid.to_vec();
    if bad_bsize_max.len() > 18 {
        bad_bsize_max[16] = 0xff;
        bad_bsize_max[17] = 0xff;
        hammer_both_decoders(&bad_bsize_max, limits, &[1, 7, 64]);
    }

    // 3. Corrupt CRC32 and ISIZE in the first BGZF member (before the trailing 28-byte EOF block).
    let first_member_end = valid.len().saturating_sub(BGZF_EOF_BLOCK.len());
    assert!(first_member_end >= 8);

    let mut bad_crc = valid.to_vec();
    bad_crc[first_member_end - 8] ^= 0x01;
    assert!(decode_pull(&bad_crc, limits, false).is_err());
    assert!(decode_push(&bad_crc, limits, false, 1).is_err());
    assert!(decode_push(&bad_crc, limits, false, 7).is_err());

    let mut bad_isize = valid.to_vec();
    bad_isize[first_member_end - 4] ^= 0x01;
    assert!(decode_pull(&bad_isize, limits, false).is_err());
    assert!(decode_push(&bad_isize, limits, false, 1).is_err());
    assert!(decode_push(&bad_isize, limits, false, 7).is_err());

    // 4. Trailing non-gzip garbage appended after the BGZF EOF block.
    let mut with_garbage = valid.to_vec();
    with_garbage.extend_from_slice(b"TRAILING_GARBAGE_BYTES");
    assert!(decode_pull(&with_garbage, limits, false).is_err());
    assert!(decode_push(&with_garbage, limits, false, 7).is_err());
}

#[test]
fn huge_declared_bam_header_and_record_lengths_never_oom_or_panic() {
    let limits = Limits {
        max_decompressed_bytes: 512 * 1024,
        max_references: 1024,
        max_ref_name_bytes: 1024,
        max_header_text_bytes: 4096,
        ..Limits::default()
    };

    // Case 1: huge l_text = u32::MAX
    let mut raw_huge_l_text = Vec::new();
    raw_huge_l_text.extend_from_slice(b"BAM\x01");
    raw_huge_l_text.extend_from_slice(&u32::MAX.to_le_bytes());
    raw_huge_l_text.extend_from_slice(b"@HD\tVN:1.6\n");
    let bam1 = bgzf_wrap_raw_bam(&raw_huge_l_text, true);
    assert!(decode_pull(&bam1, limits, false).is_err());
    assert!(decode_push(&bam1, limits, false, 7).is_err());

    // Case 2: huge n_ref = u32::MAX
    let mut raw_huge_n_ref = Vec::new();
    raw_huge_n_ref.extend_from_slice(b"BAM\x01");
    raw_huge_n_ref.extend_from_slice(&0u32.to_le_bytes());
    raw_huge_n_ref.extend_from_slice(&u32::MAX.to_le_bytes());
    let bam2 = bgzf_wrap_raw_bam(&raw_huge_n_ref, true);
    assert!(decode_pull(&bam2, limits, false).is_err());
    assert!(decode_push(&bam2, limits, false, 7).is_err());

    // Case 3: huge l_name = u32::MAX (and l_name = 0)
    for bad_l_name in [0u32, u32::MAX, 0x7fff_ffff] {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"BAM\x01");
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&bad_l_name.to_le_bytes());
        raw.extend_from_slice(b"chr1\0");
        raw.extend_from_slice(&1000u32.to_le_bytes());
        let bam = bgzf_wrap_raw_bam(&raw, true);
        assert!(decode_pull(&bam, limits, false).is_err());
        assert!(decode_push(&bam, limits, false, 7).is_err());
    }

    // Case 4: huge block_size = u32::MAX, block_size = 0, block_size = 16 (< 32 fixed header)
    for bad_bs in [0u32, 16, 31, u32::MAX, 0x7fff_ffff] {
        let mut raw = build_raw_bam(b"@HD\tVN:1.6\n", &[(b"chr1\0", 1000)], &[]);
        raw.extend_from_slice(&bad_bs.to_le_bytes());
        raw.extend_from_slice(&[0u8; 40]);
        let bam = bgzf_wrap_raw_bam(&raw, true);
        assert!(decode_pull(&bam, limits, false).is_err());
        assert!(decode_push(&bam, limits, false, 7).is_err());
    }

    // Case 5: huge l_seq = u32::MAX and huge n_cigar_op = u16::MAX inside a small block_size
    for &(bad_l_seq, bad_n_cigar, bad_l_read_name) in &[
        (u32::MAX, 1u16, 3u8),
        (0x7fff_ffff, 0u16, 3u8),
        (4u32, u16::MAX, 3u8),
        (u32::MAX, u16::MAX, 255u8),
        (4u32, 1u16, 0u8), // l_read_name == 0 (invalid)
    ] {
        let mut rec = Vec::new();
        rec.extend_from_slice(&0i32.to_le_bytes()); // ref_id
        rec.extend_from_slice(&10i32.to_le_bytes()); // pos
        rec.push(bad_l_read_name);
        rec.push(60u8); // mapq
        rec.extend_from_slice(&4680u16.to_le_bytes()); // bin
        rec.extend_from_slice(&bad_n_cigar.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes()); // flag
        rec.extend_from_slice(&bad_l_seq.to_le_bytes());
        rec.extend_from_slice(&(-1i32).to_le_bytes());
        rec.extend_from_slice(&(-1i32).to_le_bytes());
        rec.extend_from_slice(&0i32.to_le_bytes());
        rec.extend_from_slice(b"r1\0");
        rec.extend_from_slice(&(4u32 << 4).to_le_bytes());
        rec.extend_from_slice(&[0x12, 0x34, 35, 35, 35, 35]);

        let raw = build_raw_bam(b"@HD\tVN:1.6\n", &[(b"chr1\0", 1000)], &[rec]);
        let bam = bgzf_wrap_raw_bam(&raw, true);
        assert!(decode_pull(&bam, limits, false).is_err());
        assert!(decode_push(&bam, limits, false, 7).is_err());
    }
}

#[test]
fn gzip_bomb_exceeding_max_decompressed_bytes_fails_with_limit_error() {
    // 256 KiB of zeros after a valid BAM magic compresses to ~300 bytes.
    let mut raw_bomb = Vec::with_capacity(256 * 1024 + 16);
    raw_bomb.extend_from_slice(b"BAM\x01");
    raw_bomb.extend_from_slice(&(256 * 1024u32).to_le_bytes());
    raw_bomb.resize(raw_bomb.len() + 256 * 1024, b'A');
    let compressed_bomb = bgzf_wrap_raw_bam(&raw_bomb, true);
    assert!(
        compressed_bomb.len() < 4096,
        "expected high compression ratio for bomb fixture"
    );

    let tight_limits = Limits::new(16 * 1024);

    // Pull BamReader must fail with DecompressedTooLarge.
    let pull_err = match BamReader::new(compressed_bomb.as_slice(), tight_limits) {
        Ok(mut r) => {
            let mut rec = BamRecordBuf::new();
            let mut found = None;
            loop {
                match r.next_record(&mut rec) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        found = Some(e);
                        break;
                    }
                }
            }
            found.expect("bomb must exceed tight limit")
        }
        Err(e) => e,
    };
    assert!(
        matches!(pull_err, BamError::DecompressedTooLarge { .. }),
        "expected DecompressedTooLarge from pull BamReader, got: {pull_err:?}"
    );

    // PushBamDecoder across chunk sizes 1, 7, 64, 4096 must also fail with DecompressedTooLarge.
    for chunk_size in [1usize, 7, 64, 4096] {
        let mut decoder = PushBamDecoder::new(tight_limits);
        let mut on_rec = |_h: &BamHeader, _r: &BamRecordBuf| -> Result<(), ()> { Ok(()) };
        let mut push_err: Option<BamError> = None;
        for chunk in compressed_bomb.chunks(chunk_size) {
            if let Err(PushBamError::Bam(e)) = decoder.push(chunk, &mut on_rec) {
                push_err = Some(e);
                break;
            }
        }
        if push_err.is_none() {
            if let Err(PushBamError::Bam(e)) = decoder.finish(&mut on_rec) {
                push_err = Some(e);
            }
        }
        let err = push_err.expect("bomb must fail in PushBamDecoder");
        assert!(
            matches!(err, BamError::DecompressedTooLarge { .. }),
            "expected DecompressedTooLarge from PushBamDecoder (chunk={chunk_size}), got: {err:?}"
        );
    }
}

#[test]
fn malformed_mm_ml_and_cg_aux_tags_handled_cleanly_without_panics() {
    let limits = Limits::default();

    // Collection of adversarial aux payloads:
    let mut aux_cases: Vec<(&str, Vec<u8>, Vec<u32>)> = Vec::new();

    // 1. Truncated MM:Z tag (missing NUL terminator)
    aux_cases.push(("mm_missing_nul", b"MMZC+m,0,1;".to_vec(), vec![4u32 << 4]));

    // 2. ML:B,C with huge count (u32::MAX) overflowing remaining bytes
    let mut ml_huge_count = b"MLBC".to_vec();
    ml_huge_count.extend_from_slice(&u32::MAX.to_le_bytes());
    ml_huge_count.extend_from_slice(&[200, 210]);
    aux_cases.push(("ml_huge_count", ml_huge_count, vec![4u32 << 4]));

    // 3. ML:B,C with truncated count header (only 2 bytes instead of 4)
    aux_cases.push(("ml_trunc_header", b"MLBC\x02\x00".to_vec(), vec![4u32 << 4]));

    // 4. ML with unknown array subtype '?'
    let mut ml_bad_subtype = b"MLB?".to_vec();
    ml_bad_subtype.extend_from_slice(&2u32.to_le_bytes());
    ml_bad_subtype.extend_from_slice(&[1, 2]);
    aux_cases.push(("ml_bad_subtype", ml_bad_subtype, vec![4u32 << 4]));

    // 5. Unknown aux value type 'Q'
    aux_cases.push((
        "unknown_aux_type",
        b"XXQ\x01\x02\x03".to_vec(),
        vec![4u32 << 4],
    ));

    // 6. Truncated 2-byte aux header
    aux_cases.push(("truncated_tag", b"MM".to_vec(), vec![4u32 << 4]));

    // 7. CG:B,I sentinel CIGAR (4S + 1N -> standard SAMv1 CG sentinel: [l_seq << 4 | 4, n_cigar_op << 4 | 3])
    //    paired with truncated CG:B,I array count = u32::MAX
    let cg_sentinel = vec![(4u32 << 4) | 4, (10u32 << 4) | 3];
    let mut cg_huge_count = b"CGBI".to_vec();
    cg_huge_count.extend_from_slice(&u32::MAX.to_le_bytes());
    cg_huge_count.extend_from_slice(&(4u32 << 4).to_le_bytes());
    aux_cases.push(("cg_huge_count", cg_huge_count, cg_sentinel.clone()));

    // 8. CG sentinel with wrong aux type (CG:Z instead of CG:B,I)
    aux_cases.push((
        "cg_wrong_type",
        b"CGZnot_an_array\0".to_vec(),
        cg_sentinel.clone(),
    ));

    // 9. CG sentinel with invalid CIGAR op code (op=15) inside CG:B,I
    let mut cg_bad_op = b"CGBI".to_vec();
    cg_bad_op.extend_from_slice(&1u32.to_le_bytes());
    cg_bad_op.extend_from_slice(&((4u32 << 4) | 15).to_le_bytes());
    aux_cases.push(("cg_bad_op", cg_bad_op, cg_sentinel.clone()));

    // 10. CG sentinel with missing CG tag altogether
    aux_cases.push(("cg_missing", Vec::new(), cg_sentinel));

    for (label, aux, cigar) in aux_cases {
        let rec = build_record_body(0, 100, b"r1\0", 60, &cigar, 0, 4, &aux);
        let raw = build_raw_bam(b"@HD\tVN:1.6\n", &[(b"chr1\0", 10_000)], &[rec]);
        let bam = bgzf_wrap_raw_bam(&raw, true);

        // Must never panic on either decoder; pull and push must stay in parity.
        hammer_both_decoders(&bam, limits, &[1, 7, 64]);
        let pull = decode_pull(&bam, limits, true);
        let push = decode_push(&bam, limits, true, 7);
        assert_eq!(
            push, pull,
            "push/pull parity mismatch for malformed aux case `{label}`"
        );
    }
}
