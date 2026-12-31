//! Adversarial tests for `moonwater-vcf-phase-stats`:
//! - Reject `"+1"` in both `GT` and `PS`
//! - Validate `FORMAT/PS` only on phased het sites (per A2)
//! - Reject invalid UTF-8 with `invalid_utf8` (exit 2)
//! - 1-byte streaming parity
//! - RFC 8259 `\uXXXX` + UTF-16 surrogate pair decoding in JSON config
//! - SplitMix64 malformed VCF fuzzing

#![forbid(unsafe_code)]

use moonwater_vcf_phase_stats::{
    compute_phase_stats_bytes, parse_config, Config, Limits, VcfPhaseStatsStream,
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

#[test]
fn rejects_plus_sign_in_gt_and_ps_and_validates_ps_only_on_phased_hets() {
    // 1. "+1" in PS on phased het site fails with invalid_ps_value (exit 2).
    let bad_ps = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:+100\n",
    )
    .as_bytes();
    let err =
        compute_phase_stats_bytes(bad_ps, &Config::default(), &Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_ps_value");
    assert_eq!(err.exit_code(), 2);

    // 2. "+1" in GT is not parsed as allele 1 (so 0|+1 is NOT treated as a phased het).
    let plus_gt = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|+1:100\n",
    )
    .as_bytes();
    let summary =
        compute_phase_stats_bytes(plus_gt, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(summary.total_het_sites, 0);
    assert_eq!(summary.phased_het_sites, 0);

    // 3. Per A2, non-integer PS on unphased het (0/1) or hom (0|0, 1|1) is tolerated.
    let tolerated_ps = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0/1:NOTANINT\n",
        "chr1\t200\t.\tC\tT\t50\tPASS\t.\tGT:PS\t0|0:+200\n",
        "chr1\t300\t.\tG\tA\t50\tPASS\t.\tGT:PS\t1|1:BAD\n",
        "chr1\t400\t.\tT\tA\t50\tPASS\t.\tGT:PS\t0|1:400\n",
        "chr1\t900\t.\tA\tC\t50\tPASS\t.\tGT:PS\t1|0:400\n",
    )
    .as_bytes();
    let s =
        compute_phase_stats_bytes(tolerated_ps, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(s.total_het_sites, 3);
    assert_eq!(s.phased_het_sites, 2);
    assert_eq!(s.unphased_het_sites, 1);
    assert_eq!(s.n50_bp, 500);
}

#[test]
fn rejects_invalid_utf8_and_decodes_json_surrogate_pairs() {
    let mut bad_utf8 = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\nchr1\t100\t.\tA\tG\t50\tPASS\tNOTE=".to_vec();
    bad_utf8.extend_from_slice(&[0xff, 0xfe]);
    bad_utf8.extend_from_slice(b"\tGT:PS\t0|1:100\n");

    let err =
        compute_phase_stats_bytes(&bad_utf8, &Config::default(), &Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_utf8");
    assert_eq!(err.exit_code(), 2);

    // Valid BMP + surrogate pair escape decoding in sample name.
    let cfg = parse_config(br#"{"sample":"S\u0031\uD83D\uDE00"}"#).unwrap();
    assert_eq!(cfg.sample.as_deref(), Some("S1\u{1F600}"));
    // Unpaired surrogates fail closed with exit 3.
    assert_eq!(
        parse_config(br#"{"sample":"\uD800"}"#)
            .unwrap_err()
            .exit_code(),
        3
    );
    assert_eq!(
        parse_config(br#"{"sample":"\uDC00"}"#)
            .unwrap_err()
            .exit_code(),
        3
    );
}

#[test]
fn one_byte_streaming_parity_and_splitmix64_fuzzing() {
    let vcf = concat!(
        "##fileformat=VCFv4.2\r\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\r\n",
        "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:100\r\n",
        "chr1\t600\t.\tC\tT\t50\tPASS\t.\tGT:PS\t1|0:100\n",
    )
    .as_bytes();
    let expected = compute_phase_stats_bytes(vcf, &Config::default(), &Limits::default())
        .unwrap()
        .to_canonical_json();
    let mut stream = VcfPhaseStatsStream::new(Config::default(), Limits::default()).unwrap();
    for c in vcf.chunks(1) {
        stream.push(c).unwrap();
    }
    assert_eq!(stream.finish().unwrap().to_canonical_json(), expected);

    let mut rng = SplitMix64(0xFAA5_E57A_7500_2026);
    for _ in 0..96 {
        let mut m = vcf.to_vec();
        let flips = 1 + rng.next_usize(3);
        for _ in 0..flips {
            let idx = rng.next_usize(m.len());
            m[idx] = (rng.next_u64() & 0xff) as u8;
        }
        let _ = compute_phase_stats_bytes(&m, &Config::default(), &Limits::default());
    }
}
