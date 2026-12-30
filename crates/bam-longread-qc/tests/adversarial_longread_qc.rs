//! Adversarial tests for `moonwater-bam-longread-qc`:
//! - 1-byte chunk parity on both `targets` and `alignments`
//! - Early `push_targets` limit rejection before `end_targets`
//! - Sticky `failed` poisoning across subsequent calls
//! - `Error::Overflow` classification (exit 4, limit)
//! - RFC 8259 `\uXXXX` and UTF-16 surrogate pair JSON config decoding
//! - SplitMix64 malformed BAM/BED fuzzing

#![forbid(unsafe_code)]

use moonwater_bam_longread_qc::{
    compute_qc, parse_config, BamLongreadQcStream, Config, Error, Limits,
};
use moonwater_bamio::{BamRecordWriteRef, BamWriter, ReferenceSeq};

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

fn small_bam() -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 10_000,
    }];
    let mut w = BamWriter::new(Vec::new(), b"@HD\tVN:1.6\n", &refs, 6).unwrap();
    let cigar = [4u32 << 4];
    let seq = [0x12u8, 0x48u8];
    let qual = [30u8; 4];
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 10,
        mapq: 60,
        bin: 4680,
        flag: 0,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r0",
        cigar: &cigar,
        seq_packed: &seq,
        l_seq: 4,
        qual: &qual,
        aux: &[],
    })
    .unwrap();
    w.finish().unwrap()
}

#[test]
fn one_byte_streaming_matches_compute_qc_and_early_targets_limit_poison() {
    let bam = small_bam();
    let targets = b"chr1\t0\t100\r\nchr1\t200\t300\n";
    let expected = compute_qc(
        bam.as_slice(),
        targets.as_slice(),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap()
    .to_canonical_json();

    let mut s = BamLongreadQcStream::new(Config::default(), Limits::default()).unwrap();
    for c in targets.chunks(1) {
        s.push_targets(c).unwrap();
    }
    s.end_targets().unwrap();
    for c in bam.chunks(1) {
        s.push_alignments(c).unwrap();
    }
    s.end_alignments().unwrap();
    let got = s.finish().unwrap().to_canonical_json();
    assert_eq!(got, expected);

    // Early limit rejection during push_targets BEFORE end_targets, plus sticky failure.
    let lim = Limits::new(64 * 1024, 16, 1);
    let mut s2 = BamLongreadQcStream::new(Config::default(), lim).unwrap();
    s2.push_targets(b"chr1\t0\t10\n").unwrap();
    let err = s2.push_targets(b"chr1\t20\t30\n").unwrap_err();
    assert_eq!(err.kind_name(), "bed_too_many_records");
    assert_eq!(err.exit_code(), 4);
    assert!(err.is_limit());

    let poisoned_push = s2.push_targets(b"chr1\t40\t50\n").unwrap_err();
    assert_eq!(poisoned_push.exit_code(), 3);
    let poisoned_end = s2.end_targets().unwrap_err();
    assert_eq!(poisoned_end.exit_code(), 3);
}

#[test]
fn overflow_error_classification_and_json_surrogate_pair_handling() {
    assert_eq!(Error::Overflow.kind_name(), "overflow");
    assert_eq!(Error::Overflow.exit_code(), 4);
    assert!(Error::Overflow.is_limit());

    // Valid escaped BMP key works identically.
    let cfg = parse_config(br#"{"\u006dinMapq":20}"#).unwrap();
    assert_eq!(cfg.min_mapq, 20);
    // Valid surrogate pair as unknown key cleanly parses to unknown key (exit 3), not panic.
    let err = parse_config(br#"{"\uD83D\uDE00":true}"#).unwrap_err();
    assert_eq!(err.exit_code(), 3);
    assert!(err.to_string().contains('\u{1F600}'));
    // Unpaired high / low surrogates rejected fail-closed.
    assert_eq!(
        parse_config(br#"{"\uD800":true}"#).unwrap_err().exit_code(),
        3
    );
    assert_eq!(
        parse_config(br#"{"\uDC00":true}"#).unwrap_err().exit_code(),
        3
    );
}

#[test]
fn splitmix64_mutations_never_panic() {
    let bam = small_bam();
    let targets = b"chr1\t0\t50\n";
    let mut rng = SplitMix64(0x1049_8EAD_AC00_2026);
    for _ in 0..64 {
        let mut bm = bam.clone();
        let idx = rng.next_usize(bm.len());
        bm[idx] ^= 1u8 << rng.next_usize(8);
        let _ = compute_qc(
            bm.as_slice(),
            targets.as_slice(),
            &Config::default(),
            &Limits::default(),
        );
    }
    for _ in 0..32 {
        let mut tm = targets.to_vec();
        let idx = rng.next_usize(tm.len());
        tm[idx] = (rng.next_u64() & 0xff) as u8;
        let _ = compute_qc(
            bam.as_slice(),
            tm.as_slice(),
            &Config::default(),
            &Limits::default(),
        );
    }
}
