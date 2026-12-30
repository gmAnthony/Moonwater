//! Adversarial framing, CRC/ISIZE/BSIZE/FEXTRA, empty-block, and SplitMix64
//! truncation/mutation tests for `moonwater-bgzf`.

#![forbid(unsafe_code)]

use std::io::Write;

use moonwater_bgzf::{
    compress_bgzf_bytes_into, inflate_bgzf_block, parse_bgzf_block_meta, probe_bgzf_block_len,
    BgzfHeaderStatus, BgzfStreamDecoder, BgzfWriter, BGZF_EOF_BLOCK,
};

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

fn make_bgzf(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut w = BgzfWriter::new(&mut out, 6).unwrap();
    w.write_all(payload).unwrap();
    let (buf, _) = w.finish_with_stats().unwrap();
    buf.to_vec()
}

fn decode_all(bytes: &[u8]) -> Result<(Vec<u8>, bool), String> {
    if bytes.len() < 4 {
        return Err("too short for BGZF prefix".to_string());
    }
    let prefix: [u8; 4] = bytes[..4].try_into().unwrap();
    let mut dec =
        BgzfStreamDecoder::from_prefix(&bytes[4..], prefix, 1).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mut tmp = [0u8; 512];
    let tmp_len = tmp.len();
    loop {
        let n = dec
            .read_decompressed(&mut tmp, tmp_len)
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&tmp[..n]);
    }
    Ok((out, dec.into_bgzf_eof_present()))
}

#[test]
fn rejects_bad_crc_isize_bsize_and_fextra_subfields() {
    let mut block = Vec::new();
    compress_bgzf_bytes_into(b"MOONWATER_BGZF_TEST_PAYLOAD", 6, &mut block).unwrap();
    let len = block.len();

    // Corrupt CRC32 (last -8..-4).
    let mut bad_crc = block.clone();
    bad_crc[len - 8] ^= 0xff;
    let mut out = Vec::new();
    assert!(inflate_bgzf_block(&bad_crc, &mut out).is_err());

    // Corrupt ISIZE (last -4..).
    let mut bad_isize = block.clone();
    bad_isize[len - 4] ^= 0x01;
    assert!(inflate_bgzf_block(&bad_isize, &mut out).is_err());

    // Corrupt BSIZE (bytes 16..18).
    let mut bad_bsize = block.clone();
    bad_bsize[16] = bad_bsize[16].wrapping_add(1);
    assert!(inflate_bgzf_block(&bad_bsize, &mut out).is_err());

    // Clear FEXTRA flag (byte 3 bit 2).
    let mut no_fextra = block.clone();
    no_fextra[3] &= !0x04;
    assert!(probe_bgzf_block_len(&no_fextra).is_err());

    // Reserved header flag bit set.
    let mut reserved = block.clone();
    reserved[3] |= 0x20;
    assert!(probe_bgzf_block_len(&reserved).is_err());

    // Change BC subfield ID so it is missing.
    let mut no_bc = block.clone();
    no_bc[12] = b'X';
    assert!(probe_bgzf_block_len(&no_bc).is_err());

    // Truncate block metadata at every prefix < len.
    for cut in 0..len {
        let slice = &block[..cut];
        match probe_bgzf_block_len(slice) {
            Ok(BgzfHeaderStatus::NeedMore) => assert!(cut < 18),
            Ok(BgzfHeaderStatus::Ready { total_len }) => assert_eq!(total_len, len),
            Err(_) => {}
        }
        assert!(parse_bgzf_block_meta(slice).is_err() || cut >= 18);
        assert!(inflate_bgzf_block(slice, &mut out).is_err());
    }
}

#[test]
fn handles_consecutive_empty_blocks_and_eof_marker() {
    let mut stream = Vec::new();
    stream.extend_from_slice(&BGZF_EOF_BLOCK);
    stream.extend_from_slice(&BGZF_EOF_BLOCK);
    compress_bgzf_bytes_into(b"hello", 1, &mut stream).unwrap();
    stream.extend_from_slice(&BGZF_EOF_BLOCK);
    let (data, eof) = decode_all(&stream).unwrap();
    assert_eq!(data, b"hello");
    assert!(eof);
}

#[test]
fn splitmix64_prefix_truncations_and_bit_flips_never_panic() {
    let good = make_bgzf(b"ACGTACGTACGT\n".repeat(16).as_slice());

    // Every prefix truncation either succeeds (before trailer) or returns Err.
    for cut in (0..good.len()).step_by(3) {
        let _ = decode_all(&good[..cut]);
    }

    // 128 deterministic single- and multi-byte mutations.
    let mut rng = SplitMix64(0xB62F_A017_0001_2026);
    for _ in 0..128 {
        let mut mutated = good.clone();
        let flips = 1 + rng.next_usize(3);
        for _ in 0..flips {
            let idx = rng.next_usize(mutated.len());
            mutated[idx] ^= 1u8 << rng.next_usize(8);
        }
        let mut out = Vec::new();
        let _ = inflate_bgzf_block(&mutated, &mut out);
        let _ = decode_all(&mutated);
    }
}
