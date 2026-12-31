//! Adversarial tests for `moonwater-bam-cat` covering `DecompressedTooLarge`,
//! negative signed `i32` header fields, `> 1024` consecutive empty BGZF blocks,
//! 1-byte chunk parity, and SplitMix64 mutation fuzzing.

#![forbid(unsafe_code)]

use moonwater_bam_cat::{concat_slices, BamCatStream, Config, Limits, BGZF_EOF_BLOCK};
use moonwater_bamio::{compress_bgzf_bytes_into, BamWriter, ReferenceSeq};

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

fn valid_bam() -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 1000,
    }];
    BamWriter::new(Vec::new(), b"@HD\tVN:1.6\n", &refs, 6)
        .unwrap()
        .finish()
        .unwrap()
}

fn wrap_bgzf(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    compress_bgzf_bytes_into(raw, 1, &mut out).unwrap();
    out.extend_from_slice(&BGZF_EOF_BLOCK);
    out
}

#[test]
fn rejects_negative_signed_header_lengths_with_exit_2() {
    // 1. Negative l_text (-1)
    let mut raw_ltext = Vec::from(*b"BAM\x01");
    raw_ltext.extend_from_slice(&(-1i32).to_le_bytes());
    let err = concat_slices(
        &[&wrap_bgzf(&raw_ltext)],
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_bam");
    assert_eq!(err.exit_code(), 2);

    // 2. Negative n_ref (-1)
    let mut raw_nref = Vec::from(*b"BAM\x01");
    raw_nref.extend_from_slice(&0i32.to_le_bytes());
    raw_nref.extend_from_slice(&(-1i32).to_le_bytes());
    let err = concat_slices(
        &[&wrap_bgzf(&raw_nref)],
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_bam");
    assert_eq!(err.exit_code(), 2);

    // 3. Negative l_name (-1)
    let mut raw_lname = Vec::from(*b"BAM\x01");
    raw_lname.extend_from_slice(&0i32.to_le_bytes());
    raw_lname.extend_from_slice(&1i32.to_le_bytes());
    raw_lname.extend_from_slice(&(-1i32).to_le_bytes());
    let err = concat_slices(
        &[&wrap_bgzf(&raw_lname)],
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_bam");
    assert_eq!(err.exit_code(), 2);

    // 4. Negative l_ref (-1)
    let mut raw_lref = Vec::from(*b"BAM\x01");
    raw_lref.extend_from_slice(&0i32.to_le_bytes());
    raw_lref.extend_from_slice(&1i32.to_le_bytes());
    raw_lref.extend_from_slice(&5i32.to_le_bytes());
    raw_lref.extend_from_slice(b"chr1\0");
    raw_lref.extend_from_slice(&(-1i32).to_le_bytes());
    let err = concat_slices(
        &[&wrap_bgzf(&raw_lref)],
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_bam");
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn rejects_header_inflated_bytes_limit_and_consecutive_empty_block_flood() {
    let bam = valid_bam();
    let lim = Limits {
        max_decompressed_bytes: 8,
        ..Limits::default()
    };
    let err = concat_slices(&[bam.as_slice()], &Config::default(), lim).unwrap_err();
    assert_eq!(err.kind_name(), "decompressed_too_large");
    assert_eq!(err.exit_code(), 4);
    assert!(err.is_limit());

    // > 1024 consecutive empty BGZF blocks inside header fails closed.
    let mut flood = Vec::with_capacity(1026 * BGZF_EOF_BLOCK.len());
    for _ in 0..1026 {
        flood.extend_from_slice(&BGZF_EOF_BLOCK);
    }
    let err =
        concat_slices(&[flood.as_slice()], &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_bgzf");
}

#[test]
fn one_byte_streaming_matches_concat_slices_and_splitmix64_never_panics() {
    let b1 = valid_bam();
    let b2 = valid_bam();
    let expected = concat_slices(
        &[b1.as_slice(), b2.as_slice()],
        &Config::default(),
        Limits::default(),
    )
    .unwrap();

    let mut stream = BamCatStream::new(Config::default(), Limits::default()).unwrap();
    let mut got = Vec::new();
    for item in [b1.as_slice(), b2.as_slice()] {
        for c in item.chunks(1) {
            stream.push(c, &mut got).unwrap();
        }
        stream.end_item(&mut got).unwrap();
    }
    stream.finish(&mut got).unwrap();
    assert_eq!(got, expected);

    let mut rng = SplitMix64(0xB43C_A700_0001_2026);
    for _ in 0..64 {
        let mut m = b1.clone();
        let flips = 1 + rng.next_usize(3);
        for _ in 0..flips {
            let idx = rng.next_usize(m.len());
            m[idx] ^= 1u8 << rng.next_usize(8);
        }
        let _ = concat_slices(&[m.as_slice()], &Config::default(), Limits::default());
    }
}
