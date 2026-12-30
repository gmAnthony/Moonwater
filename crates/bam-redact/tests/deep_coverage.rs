#![forbid(unsafe_code)]

use std::io::{self, Cursor, Read};

use moonwater_bam_redact::{
    format_error_json, parse_config, redact_to_vec, AuxTagPolicy, BamRedactStream, Config, Error,
    Limits, STRUCTURAL_SAFE_TAGS,
};
use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, probe_bgzf_block_len, BamReader, BamRecordBuf,
    BamRecordWriteRef, BamWriter, BgzfHeaderStatus, ReferenceSeq, BGZF_EOF_BLOCK,
};

const SAMPLE_PHI_BAM: &[u8] = include_bytes!("../fixtures/sample-phi.bam");
const EXPECTED_FULL: &[u8] = include_bytes!("../fixtures/expected-redacted-full.bam");
const EXPECTED_HEADERS_ONLY: &[u8] =
    include_bytes!("../fixtures/expected-redacted-headers-only.bam");
const NOT_A_BAM: &[u8] = include_bytes!("../fixtures/not-a-bam.sam");

struct OneByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> OneByteReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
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

fn inflate_all_bgzf(bgzf: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    let mut block_out = Vec::new();
    let mut pos = 0usize;
    while pos < bgzf.len() {
        let BgzfHeaderStatus::Ready { total_len } =
            probe_bgzf_block_len(&bgzf[pos..]).expect("bgzf header")
        else {
            panic!("unexpected truncated bgzf");
        };
        inflate_bgzf_block(&bgzf[pos..pos + total_len], &mut block_out).expect("inflate");
        raw.extend_from_slice(&block_out);
        pos += total_len;
    }
    raw
}

fn rechunk_bgzf(raw: &[u8], block_size: usize, include_eof: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in raw.chunks(block_size) {
        compress_bgzf_bytes_into(chunk, 1, &mut out).expect("compress");
    }
    if include_eof {
        out.extend_from_slice(&BGZF_EOF_BLOCK);
    }
    out
}

type RedactedRecord = (Vec<u8>, Vec<u8>, Vec<[u8; 2]>);

fn read_bam_summary(bam: &[u8]) -> (String, Vec<RedactedRecord>) {
    let mut reader = BamReader::new_with_header_text(Cursor::new(bam), Limits::default()).unwrap();
    let hdr =
        String::from_utf8_lossy(reader.header().header_text.as_deref().unwrap_or(b"")).into_owned();
    let mut rec = BamRecordBuf::new();
    let mut out = Vec::new();
    while reader.next_record(&mut rec).unwrap() {
        let tags: Vec<[u8; 2]> = rec.aux_raw_iter().map(|f| f.unwrap().tag).collect();
        out.push((
            rec.read_name_bytes().to_vec(),
            rec.seq_packed().to_vec(),
            tags,
        ));
    }
    (hdr, out)
}

fn build_empty_header_only_bam() -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 5000,
    }];
    let hdr = b"@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:5000\n@RG\tID:PATIENT_123\tSM:JaneDoe\n@CO\tsecret comment\n";
    let w = BamWriter::new(Vec::new(), hdr, &refs, 1).expect("writer");
    w.finish().expect("finish")
}

#[test]
fn empty_header_only_bam_scrubs_phi_headers_cleanly() {
    let empty = build_empty_header_only_bam();
    let out = redact_to_vec(
        Cursor::new(&empty),
        &Config::with_seed(42),
        Limits::default(),
    )
    .unwrap();
    assert!(out.ends_with(&BGZF_EOF_BLOCK));
    let (hdr, recs) = read_bam_summary(&out);
    assert!(recs.is_empty());
    assert!(!hdr.contains("PATIENT_123"));
    assert!(!hdr.contains("JaneDoe"));
    assert!(!hdr.contains("secret comment"));
    assert!(hdr.contains("@SQ\tSN:chr1\tLN:5000"));
}

#[test]
fn seed_determinism_and_distinctness_plus_all_toggle_combinations() {
    // Full redaction with seed 42 matches golden
    let full = redact_to_vec(
        Cursor::new(SAMPLE_PHI_BAM),
        &Config::with_seed(20261215),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(full, EXPECTED_FULL);

    // Different seed produces distinct redacted QNAMEs/sequences
    let other_seed = redact_to_vec(
        Cursor::new(SAMPLE_PHI_BAM),
        &Config::with_seed(9999),
        Limits::default(),
    )
    .unwrap();
    let (_, recs_a) = read_bam_summary(&full);
    let (_, recs_b) = read_bam_summary(&other_seed);
    assert_eq!(recs_a.len(), recs_b.len());
    assert_ne!(recs_a[0].0, recs_b[0].0);

    // Headers + read names only (sequences preserved) matches golden
    let headers_only_cfg = Config {
        seed: 20261215,
        scrub_headers: true,
        scrub_read_names: true,
        scrub_sequences: false,
        aux_tag_policy: AuxTagPolicy::StripIdentifying,
        compression_level: 6,
        require_bgzf_eof: false,
    };
    let headers_only = redact_to_vec(
        Cursor::new(SAMPLE_PHI_BAM),
        &headers_only_cfg,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(headers_only, EXPECTED_HEADERS_ONLY);

    // scrub_read_names=false + AuxTagPolicy::KeepAll preserves original QNAMEs and tags
    let keep_all_cfg = Config {
        seed: 20261215,
        scrub_headers: false,
        scrub_read_names: false,
        scrub_sequences: false,
        aux_tag_policy: AuxTagPolicy::KeepAll,
        compression_level: 6,
        require_bgzf_eof: false,
    };
    let keep_all = redact_to_vec(
        Cursor::new(SAMPLE_PHI_BAM),
        &keep_all_cfg,
        Limits::default(),
    )
    .unwrap();
    let (_, orig_recs) = read_bam_summary(SAMPLE_PHI_BAM);
    let (_, kept_recs) = read_bam_summary(&keep_all);
    assert_eq!(orig_recs, kept_recs);

    // AuxTagPolicy::StripAll removes all regular tags; StripIdentifying keeps allowlist only
    let strip_all = redact_to_vec(
        Cursor::new(SAMPLE_PHI_BAM),
        &Config {
            aux_tag_policy: AuxTagPolicy::StripAll,
            compression_level: 0,
            ..Config::with_seed(20261215)
        },
        Limits::default(),
    )
    .unwrap();
    let (_, recs_strip_all) = read_bam_summary(&strip_all);
    for (_, _, tags) in &recs_strip_all {
        assert!(tags.is_empty());
    }

    let (_, recs_strip_id) = read_bam_summary(&full);
    for (_, _, tags) in &recs_strip_id {
        for tag in tags {
            assert!(STRUCTURAL_SAFE_TAGS.contains(tag));
        }
    }

    // scrub_headers=false preserves @RG/@CO text
    let keep_hdr = redact_to_vec(
        Cursor::new(&build_empty_header_only_bam()),
        &Config {
            scrub_headers: false,
            compression_level: 9,
            ..Config::with_seed(20261215)
        },
        Limits::default(),
    )
    .unwrap();
    let (hdr_text, _) = read_bam_summary(&keep_hdr);
    assert!(hdr_text.contains("PATIENT_123"));
    assert!(hdr_text.contains("secret comment"));
}

#[test]
fn paired_mate_qname_consistency_preserved_under_redaction() {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 5000,
    }];
    let mut w = BamWriter::new(
        Vec::new(),
        b"@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:5000\n",
        &refs,
        1,
    )
    .expect("writer");
    let cigar = [4u32 << 4];
    let seq = [0x12u8, 0x48u8];
    let qual = [30u8; 4];
    for pos in [100, 300] {
        w.write_record_parts(&BamRecordWriteRef {
            ref_id: 0,
            pos,
            mapq: 60,
            bin: 4680,
            flag: 0x1,
            next_ref_id: 0,
            next_pos: 300,
            tlen: 200,
            read_name: b"PATIENT_MATE_PAIR_001",
            cigar: &cigar,
            l_seq: 4,
            seq_packed: &seq,
            qual: &qual,
            aux: &[],
        })
        .unwrap();
    }
    let bam = w.finish().unwrap();
    let redacted =
        redact_to_vec(Cursor::new(&bam), &Config::with_seed(77), Limits::default()).unwrap();
    let (_, recs) = read_bam_summary(&redacted);
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0].0, recs[1].0);
    assert!(recs[0].0.starts_with(b"mw_"));
    assert_eq!(recs[0].0.len(), 19);
}

#[test]
fn parse_config_covers_all_fields_and_rejects_invalid_inputs() {
    let parsed = parse_config(
        br#"{
            "seed": 12345,
            "scrubHeaders": false,
            "scrubReadNames": false,
            "scrubSequences": false,
            "auxTagPolicy": "strip_all",
            "compressionLevel": 2,
            "requireBgzfEof": true
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.seed, 12345);
    assert!(!parsed.scrub_headers);
    assert!(!parsed.scrub_read_names);
    assert!(!parsed.scrub_sequences);
    assert_eq!(parsed.aux_tag_policy, AuxTagPolicy::StripAll);
    assert_eq!(parsed.compression_level, 2);
    assert!(parsed.require_bgzf_eof);

    assert_eq!(AuxTagPolicy::StripIdentifying.as_str(), "strip_identifying");
    assert_eq!(AuxTagPolicy::StripAll.as_str(), "strip_all");
    assert_eq!(AuxTagPolicy::KeepAll.as_str(), "keep_all");
    assert_eq!(AuxTagPolicy::from_config_str("invalid"), None);

    for bad in [
        // Missing required seed
        &b"{}"[..],
        &b"{\"scrubHeaders\":true}"[..],
        &b"{\"seed\":1,\"compressionLevel\":10}"[..],
        &b"{\"seed\":1,\"auxTagPolicy\":\"nope\"}"[..],
        &b"{\"seed\":1,\"seed\":2}"[..],
        &b"{\"seed\":1,\"unknown\":true}"[..],
        &b"{\"seed\":\"1\"}"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert_eq!(err.kind_name(), "invalid_config");
        assert_eq!(err.exit_code(), 3);
        assert!(format_error_json(&err).contains("invalid_config"));
    }
}

#[test]
fn error_kinds_corrupt_missing_eof_limits_and_zero_threads() {
    // Plain SAM instead of BAM
    let err = redact_to_vec(
        Cursor::new(NOT_A_BAM),
        &Config::with_seed(1),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Missing BGZF EOF when required
    let stripped = &SAMPLE_PHI_BAM[..SAMPLE_PHI_BAM.len() - BGZF_EOF_BLOCK.len()];
    let err = redact_to_vec(
        Cursor::new(stripped),
        &Config {
            require_bgzf_eof: true,
            ..Config::with_seed(1)
        },
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");

    // Truncated BGZF
    let err = redact_to_vec(
        Cursor::new(&SAMPLE_PHI_BAM[..20]),
        &Config::with_seed(1),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Limit breach
    let err = redact_to_vec(
        Cursor::new(SAMPLE_PHI_BAM),
        &Config::with_seed(1),
        Limits {
            max_decompressed_bytes: 16,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Zero threads
    let err = redact_to_vec(
        Cursor::new(SAMPLE_PHI_BAM),
        &Config::with_seed(1),
        Limits {
            threads: 0,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_config");
}

#[test]
fn chunk_boundary_invariance_reader_push_stream_and_split_bgzf() {
    let cfg = Config::with_seed(20261215);

    // 1. One-byte Read chunks
    let one_byte =
        redact_to_vec(OneByteReader::new(SAMPLE_PHI_BAM), &cfg, Limits::default()).unwrap();
    assert_eq!(one_byte, EXPECTED_FULL);

    // 2. Multi-BGZF-block BAM split every 19 uncompressed bytes
    let raw = inflate_all_bgzf(SAMPLE_PHI_BAM);
    let split_bgzf = rechunk_bgzf(&raw, 19, true);
    let from_split = redact_to_vec(Cursor::new(&split_bgzf), &cfg, Limits::default()).unwrap();
    assert_eq!(from_split, EXPECTED_FULL);

    // 3. Push stream fed 1 byte at a time over split-BGZF BAM
    let mut stream = BamRedactStream::new(cfg, Limits::default()).unwrap();
    let mut streamed = Vec::new();
    for b in split_bgzf.chunks(1) {
        stream.push(b, &mut streamed).unwrap();
    }
    stream.finish(&mut streamed).unwrap();
    assert_eq!(streamed, EXPECTED_FULL);

    // 4. Push stream rejects missing BGZF EOF when require_bgzf_eof=true
    let stripped = rechunk_bgzf(&raw, 19, false);
    let mut strict = BamRedactStream::new(
        Config {
            require_bgzf_eof: true,
            ..Config::with_seed(20261215)
        },
        Limits::default(),
    )
    .unwrap();
    let mut dummy = Vec::new();
    strict.push(&stripped, &mut dummy).unwrap();
    let err = strict.finish(&mut dummy).unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_redact_matches_single_threaded_bytes() {
    let raw = inflate_all_bgzf(SAMPLE_PHI_BAM);
    let split_bgzf = rechunk_bgzf(&raw, 23, true);
    let cfg = Config::with_seed(20261215);
    let t1 = redact_to_vec(
        Cursor::new(&split_bgzf),
        &cfg,
        Limits {
            threads: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    let t2 = redact_to_vec(
        Cursor::new(&split_bgzf),
        &cfg,
        Limits {
            threads: 2,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(t1, EXPECTED_FULL);
    assert_eq!(t2, EXPECTED_FULL);
}
