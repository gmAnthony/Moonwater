//! Adversarial framing, typed-value, OOB-index, limit, 1-byte streaming parity,
//! and SplitMix64 mutation/truncation tests for `moonwater-bcfio`.

#![forbid(unsafe_code)]

use std::io::Write;

use moonwater_bcfio::{
    decode_record_to_vcf_line, encode_vcf_fields_to_record, BcfEvent, BcfHeader, BcfReader,
    BcfRecordBuf, BcfWriter, BgzfWriter, Limits, PushBcfDecoder, PushBcfError,
    DEFAULT_COMPRESSION_LEVEL,
};

const HDR: &str = "\
##fileformat=VCFv4.2
##FILTER=<ID=LowQual,Description=\"Low quality\">
##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">
##INFO=<ID=AF,Number=A,Type=Float,Description=\"AF\">
##FORMAT=<ID=GT,Number=1,Type=String,Description=\"GT\">
##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"DP\">
##contig=<ID=chr1,length=10000>
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1
";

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

fn bgzf_wrap(raw: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut w = BgzfWriter::new(&mut buf, DEFAULT_COMPRESSION_LEVEL).unwrap();
    w.write_all(raw).unwrap();
    w.finish_with_stats().unwrap().0.to_vec()
}

fn sample_bcf() -> Vec<u8> {
    let hdr = BcfHeader::parse(HDR).unwrap();
    let mut w = BcfWriter::new(Vec::new(), &hdr, DEFAULT_COMPRESSION_LEVEL).unwrap();
    let mut rec = BcfRecordBuf::default();
    encode_vcf_fields_to_record(
        &hdr,
        1,
        "chr1",
        10,
        "rs1",
        "A",
        "G",
        "30",
        "PASS",
        "DP=12;AF=0.5",
        Some("GT:DP"),
        &["0/1:12"],
        &mut rec,
    )
    .unwrap();
    w.write_record(&rec).unwrap();
    w.finish().unwrap()
}

fn raw_bcf_header_only(magic: &[u8; 5], l_text: u32, text: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(magic);
    raw.extend_from_slice(&l_text.to_le_bytes());
    raw.extend_from_slice(text);
    raw
}

#[test]
fn rejects_bad_magic_header_lengths_and_record_bounds() {
    // Non-gzip input.
    assert_eq!(
        BcfReader::new(b"NOT_GZIP".as_slice(), Limits::default())
            .err()
            .unwrap()
            .kind_name(),
        "not_gzip"
    );

    // Valid gzip wrapping bad BCF magic.
    let bad_magic = bgzf_wrap(b"VCF\x02\x02\x00\x00\x00\x00");
    assert_eq!(
        BcfReader::new(bad_magic.as_slice(), Limits::default())
            .err()
            .unwrap()
            .kind_name(),
        "invalid_magic"
    );

    // Header text length exceeds max_header_text_bytes.
    let hdr_bytes = HDR.as_bytes();
    let mut h_with_nul = hdr_bytes.to_vec();
    h_with_nul.push(0);
    let oversized_hdr = bgzf_wrap(&raw_bcf_header_only(
        b"BCF\x02\x02",
        h_with_nul.len() as u32,
        &h_with_nul,
    ));
    let lim = Limits {
        max_header_text_bytes: 16,
        ..Limits::default()
    };
    assert_eq!(
        BcfReader::new(oversized_hdr.as_slice(), lim)
            .err()
            .unwrap()
            .kind_name(),
        "limit_exceeded"
    );

    // Malformed record: l_shared < 24 and l_shared + l_indiv overflow / OOB contig rid.
    let mut raw = raw_bcf_header_only(b"BCF\x02\x02", h_with_nul.len() as u32, &h_with_nul);
    raw.extend_from_slice(&8u32.to_le_bytes()); // l_shared = 8 (< 24)
    raw.extend_from_slice(&0u32.to_le_bytes()); // l_indiv = 0
    raw.extend_from_slice(&[0u8; 8]);
    let bad_shared = bgzf_wrap(&raw);
    let mut r = BcfReader::new(bad_shared.as_slice(), Limits::default()).unwrap();
    let mut rec = BcfRecordBuf::default();
    assert!(r.next_record(&mut rec).is_err());

    // Record with OOB contig rid = 999 fails on decode.
    let mut raw_oob = raw_bcf_header_only(b"BCF\x02\x02", h_with_nul.len() as u32, &h_with_nul);
    let mut shared = vec![0u8; 24];
    shared[0..4].copy_from_slice(&999i32.to_le_bytes()); // invalid rid
    shared[4..8].copy_from_slice(&10i32.to_le_bytes()); // pos
    shared[8..12].copy_from_slice(&1i32.to_le_bytes()); // rlen
    shared[16..20].copy_from_slice(&0u32.to_le_bytes()); // n_info=0, n_allele=0
    raw_oob.extend_from_slice(&(shared.len() as u32).to_le_bytes());
    raw_oob.extend_from_slice(&0u32.to_le_bytes());
    raw_oob.extend_from_slice(&shared);
    let oob_bcf = bgzf_wrap(&raw_oob);
    let mut r2 = BcfReader::new(oob_bcf.as_slice(), Limits::default()).unwrap();
    let mut line = String::new();
    let res = r2
        .next_record(&mut rec)
        .and_then(|_| decode_record_to_vcf_line(r2.header(), &rec, 1, &mut line));
    assert!(res.is_err());

    // Oversized decompressed byte limit fails with DecompressedTooLarge.
    let good = sample_bcf();
    let err = BcfReader::new(good.as_slice(), Limits::new(16))
        .err()
        .unwrap();
    assert_eq!(err.kind_name(), "decompressed_too_large");
}

#[test]
fn push_decoder_matches_pull_reader_at_1_byte_chunks() {
    let bcf = sample_bcf();
    let mut pull = BcfReader::new(bcf.as_slice(), Limits::default()).unwrap();
    let mut rec = BcfRecordBuf::default();
    let mut expected_lines = Vec::new();
    let mut line_no = 0u64;
    while pull.next_record(&mut rec).unwrap() {
        line_no += 1;
        let mut s = String::new();
        decode_record_to_vcf_line(pull.header(), &rec, line_no, &mut s).unwrap();
        expected_lines.push(s);
    }
    assert!(pull.finish(true).unwrap());

    let mut push = PushBcfDecoder::new(Limits::default());
    let mut got_lines = Vec::new();
    let mut push_rec_no = 0u64;
    for chunk in bcf.chunks(1) {
        push.push(chunk, |ev: BcfEvent<'_>| {
            if let BcfEvent::Record { header, record, .. } = ev {
                push_rec_no += 1;
                let mut s = String::new();
                decode_record_to_vcf_line(header, record, push_rec_no, &mut s)
                    .map_err(|e| format!("{e}"))?;
                got_lines.push(s);
            }
            Ok::<(), String>(())
        })
        .map_err(|e: PushBcfError<String>| format!("{e}"))
        .unwrap();
    }
    let eof = push
        .finish(true, |ev: BcfEvent<'_>| {
            if let BcfEvent::Record { header, record, .. } = ev {
                push_rec_no += 1;
                let mut s = String::new();
                decode_record_to_vcf_line(header, record, push_rec_no, &mut s)
                    .map_err(|e| format!("{e}"))?;
                got_lines.push(s);
            }
            Ok::<(), String>(())
        })
        .unwrap();
    assert!(eof);
    assert_eq!(got_lines, expected_lines);
}

#[test]
fn splitmix64_mutations_and_truncations_never_panic() {
    let good = sample_bcf();
    let mut rec = BcfRecordBuf::default();
    let mut line = String::new();

    for cut in (0..good.len()).step_by(4) {
        if let Ok(mut r) = BcfReader::new(&good[..cut], Limits::new(65_536)) {
            while let Ok(true) = r.next_record(&mut rec) {
                let _ = decode_record_to_vcf_line(r.header(), &rec, 1, &mut line);
            }
            let _ = r.finish(true);
        }
    }

    let mut rng = SplitMix64(0xBCF0_DEAD_BEEF_2026);
    for _ in 0..96 {
        let mut mutated = good.clone();
        let flips = 1 + rng.next_usize(3);
        for _ in 0..flips {
            let idx = rng.next_usize(mutated.len());
            mutated[idx] ^= 1u8 << rng.next_usize(8);
        }
        if let Ok(mut r) = BcfReader::new(mutated.as_slice(), Limits::new(65_536)) {
            let mut count = 0usize;
            while count < 16 {
                match r.next_record(&mut rec) {
                    Ok(true) => {
                        let _ = decode_record_to_vcf_line(r.header(), &rec, 1, &mut line);
                        count += 1;
                    }
                    _ => break,
                }
            }
        };
    }
}
