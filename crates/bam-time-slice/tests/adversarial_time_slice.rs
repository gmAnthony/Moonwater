//! Adversarial tests for `moonwater-bam-time-slice` (0-based `record_index`,
//! 1-byte streaming parity, and SplitMix64 BAM mutation/truncation fuzzing).

#![forbid(unsafe_code)]

use moonwater_bam_time_slice::{
    slice_to_vec, BamTimeSliceStream, Config, Limits, MissingTagPolicy, Mode,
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

fn make_st_aux(ts: &str) -> Vec<u8> {
    let mut aux = Vec::with_capacity(3 + ts.len() + 1);
    aux.extend_from_slice(b"stZ");
    aux.extend_from_slice(ts.as_bytes());
    aux.push(0);
    aux
}

fn build_bam(reads: &[(&str, Option<&str>)]) -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 1000,
    }];
    let header = b"@HD\tVN:1.6\n@RG\tID:rg1\tDT:2026-01-01T00:00:00Z\n";
    let mut w = BamWriter::new(Vec::new(), header, &refs, 6).unwrap();
    for (i, &(qname, st)) in reads.iter().enumerate() {
        let aux = st.map(make_st_aux).unwrap_or_default();
        let cigar = [4u32 << 4];
        let seq = [0x12u8, 0x48u8];
        let qual = [30u8; 4];
        w.write_record_parts(&BamRecordWriteRef {
            ref_id: 0,
            pos: i as i32 * 10,
            mapq: 60,
            bin: 4680,
            flag: 0,
            next_ref_id: -1,
            next_pos: -1,
            tlen: 0,
            read_name: qname.as_bytes(),
            cigar: &cigar,
            seq_packed: &seq,
            l_seq: 4,
            qual: &qual,
            aux: &aux,
        })
        .unwrap();
    }
    w.finish().unwrap()
}

#[test]
fn record_index_is_zero_based_in_pull_and_push_modes() {
    let bam = build_bam(&[
        ("r0", Some("2026-01-01T00:00:05Z")),
        ("r1", None),
        ("r2", Some("2026-01-01T00:00:10Z")),
    ]);
    let cfg = Config {
        mode: Mode::ElapsedSeconds,
        missing_tag_policy: MissingTagPolicy::Reject,
        ..Config::default()
    };

    let pull_err = slice_to_vec(bam.as_slice(), &cfg, Limits::default()).unwrap_err();
    assert_eq!(pull_err.kind_name(), "missing_st_tag");
    assert_eq!(pull_err.record_index(), Some(1));
    assert_eq!(pull_err.exit_code(), 2);

    let mut stream = BamTimeSliceStream::new(cfg, Limits::default()).unwrap();
    let mut out = Vec::new();
    let mut push_err = None;
    for chunk in bam.chunks(1) {
        if let Err(e) = stream.push(chunk, &mut out) {
            push_err = Some(e);
            break;
        }
    }
    if push_err.is_none() {
        push_err = stream.finish(&mut out).err();
    }
    let err = push_err.expect("push stream must report missing_st_tag");
    assert_eq!(err.kind_name(), "missing_st_tag");
    assert_eq!(err.record_index(), Some(1));
}

#[test]
fn stream_one_byte_chunk_parity_matches_pull_slice() {
    let bam = build_bam(&[
        ("r0", Some("2026-01-01T00:00:05Z")),
        ("r1", Some("2026-01-01T00:05:00Z")),
        ("r2", Some("2026-01-01T00:20:00Z")),
    ]);
    let cfg = Config {
        mode: Mode::ElapsedSeconds,
        max_elapsed_seconds: Some(600),
        require_bgzf_eof: true,
        ..Config::default()
    };
    let expected = slice_to_vec(bam.as_slice(), &cfg, Limits::default()).unwrap();

    let mut stream = BamTimeSliceStream::new(cfg, Limits::default()).unwrap();
    let mut got = Vec::new();
    for c in bam.chunks(1) {
        stream.push(c, &mut got).unwrap();
    }
    stream.finish(&mut got).unwrap();
    assert_eq!(got, expected);
}

#[test]
fn splitmix64_bam_mutations_and_truncations_never_panic() {
    let bam = build_bam(&[
        ("r0", Some("2026-01-01T00:00:05Z")),
        ("r1", Some("2026-01-01T00:02:00Z")),
    ]);
    let cfg = Config {
        mode: Mode::ElapsedSeconds,
        require_bgzf_eof: true,
        ..Config::default()
    };
    for cut in (0..bam.len()).step_by(3) {
        let _ = slice_to_vec(&bam[..cut], &cfg, Limits::default());
    }
    let mut rng = SplitMix64(0x713E_511C_E000_2026);
    for _ in 0..80 {
        let mut m = bam.clone();
        let flips = 1 + rng.next_usize(3);
        for _ in 0..flips {
            let idx = rng.next_usize(m.len());
            m[idx] ^= 1u8 << rng.next_usize(8);
        }
        let _ = slice_to_vec(m.as_slice(), &cfg, Limits::default());
    }
}
