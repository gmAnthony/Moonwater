#![forbid(unsafe_code)]

use std::io::{self, Cursor, Read};

use moonwater_bam_umi_stats::{
    analyze, format_ratio_6dp, parse_config, BamUmiStatsStream, Config, Error, GroupBy, Limits,
    UmiTag,
};
use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, probe_bgzf_block_len, BamRecordWriteRef,
    BamWriter, BgzfHeaderStatus, ReferenceSeq, BGZF_EOF_BLOCK, FLAG_DUPLICATE, FLAG_QC_FAIL,
    FLAG_REVERSE, FLAG_SECONDARY, FLAG_SUPPLEMENTARY, FLAG_UNMAPPED,
};

const SAMPLE_BAM: &[u8] = include_bytes!("../fixtures/sample.bam");
const EMPTY_BAM: &[u8] = include_bytes!("../fixtures/empty.bam");
const EXPECTED_EMPTY_JSON: &[u8] = include_bytes!("../fixtures/expected-empty.json");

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
            probe_bgzf_block_len(&bgzf[pos..]).expect("valid bgzf header")
        else {
            panic!("unexpected truncated bgzf fixture");
        };
        inflate_bgzf_block(&bgzf[pos..pos + total_len], &mut block_out).expect("inflate bgzf");
        raw.extend_from_slice(&block_out);
        pos += total_len;
    }
    raw
}

fn rechunk_bgzf(raw: &[u8], block_size: usize, include_eof: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in raw.chunks(block_size) {
        compress_bgzf_bytes_into(chunk, 1, &mut out).expect("compress chunk");
    }
    if include_eof {
        out.extend_from_slice(&BGZF_EOF_BLOCK);
    }
    out
}

fn aux_z(tag: [u8; 2], value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + value.len() + 1);
    out.extend_from_slice(&tag);
    out.push(b'Z');
    out.extend_from_slice(value);
    out.push(0);
    out
}

fn build_synthetic_umi_bam() -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 10_000,
    }];
    let header = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:10000\n";
    let mut w = BamWriter::new(Vec::new(), header, &refs, 1).expect("writer");
    let cigar = [4u32 << 4]; // 4M
    let seq = [0x12u8, 0x48u8]; // ACGT
    let qual = [30u8; 4];

    // Record 1: primary mapped, MAPQ 60, RX=AAAA-CCCC, MI=1/A
    let mut aux1 = aux_z(*b"RX", b"AAAA-CCCC");
    aux1.extend_from_slice(&aux_z(*b"MI", b"1/A"));
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 100,
        mapq: 60,
        bin: 4680,
        flag: 0,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r1",
        cigar: &cigar,
        l_seq: 4,
        seq_packed: &seq,
        qual: &qual,
        aux: &aux1,
    })
    .unwrap();

    // Record 2: PCR duplicate on reverse strand at same coord, RX=CCCC-AAAA (duplex partner), MI=1/B
    let mut aux2 = aux_z(*b"RX", b"CCCC-AAAA");
    aux2.extend_from_slice(&aux_z(*b"MI", b"1/B"));
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 100,
        mapq: 50,
        bin: 4680,
        flag: FLAG_REVERSE | FLAG_DUPLICATE,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r2",
        cigar: &cigar,
        l_seq: 4,
        seq_packed: &seq,
        qual: &qual,
        aux: &aux2,
    })
    .unwrap();

    // Record 3: primary mapped at DIFFERENT coord (200), same RX=AAAA-CCCC, NO MI tag, MAPQ=255 (unavailable)
    let aux3 = aux_z(*b"RX", b"AAAA-CCCC");
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 200,
        mapq: 255,
        bin: 4680,
        flag: 0,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r3",
        cigar: &cigar,
        l_seq: 4,
        seq_packed: &seq,
        qual: &qual,
        aux: &aux3,
    })
    .unwrap();

    // Record 4: unmapped read with RX=GGGG
    let aux4 = aux_z(*b"RX", b"GGGG");
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: -1,
        pos: -1,
        mapq: 0,
        bin: 4680,
        flag: FLAG_UNMAPPED,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r4",
        cigar: &[],
        l_seq: 4,
        seq_packed: &seq,
        qual: &qual,
        aux: &aux4,
    })
    .unwrap();

    // Record 5: secondary alignment with RX=TTTT
    let aux5 = aux_z(*b"RX", b"TTTT");
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 300,
        mapq: 60,
        bin: 4680,
        flag: FLAG_SECONDARY,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r5",
        cigar: &cigar,
        l_seq: 4,
        seq_packed: &seq,
        qual: &qual,
        aux: &aux5,
    })
    .unwrap();

    // Record 6: supplementary + QC-fail, untagged
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 350,
        mapq: 60,
        bin: 4680,
        flag: FLAG_SUPPLEMENTARY | FLAG_QC_FAIL,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r6",
        cigar: &cigar,
        l_seq: 4,
        seq_packed: &seq,
        qual: &qual,
        aux: &[],
    })
    .unwrap();

    // Record 7: primary mapped, untagged
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 400,
        mapq: 40,
        bin: 4680,
        flag: 0,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r7",
        cigar: &cigar,
        l_seq: 4,
        seq_packed: &seq,
        qual: &qual,
        aux: &[],
    })
    .unwrap();

    w.finish().expect("finish bam")
}

#[test]
fn empty_header_only_bam_matches_expected_json() {
    let stats = analyze(
        Cursor::new(EMPTY_BAM),
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(stats.total_records, 0);
    assert_eq!(stats.eligible_records, 0);
    assert_eq!(stats.distinct_families, 0);
    assert!(stats.duplication_rate.is_none());
    assert!(stats.mean_family_size.is_none());
    assert!(stats.median_family_size.is_none());
    let expected = std::str::from_utf8(EXPECTED_EMPTY_JSON).unwrap().trim();
    assert_eq!(
        std::str::from_utf8(&stats.to_canonical_json()).unwrap(),
        expected
    );
}

#[test]
fn config_umi_tag_rx_mi_and_auto_modes() {
    let bam = build_synthetic_umi_bam();

    let rx = analyze(
        Cursor::new(&bam),
        &Config {
            umi_tag: UmiTag::Rx,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(rx.total_records, 7);
    assert_eq!(rx.eligible_records, 5); // r1, r2 (dup retained), r3, r4 (unmapped), r7 (untagged)
    assert_eq!(rx.skipped_records, 2); // r5 secondary, r6 supp+qcfail
    assert_eq!(rx.tagged_records, 4);
    assert_eq!(rx.untagged_records, 1);
    assert_eq!(rx.distinct_families, 3); // AAAA-CCCC (2), CCCC-AAAA (1), GGGG (1)
    assert_eq!(rx.duplex_families, 1); // AAAA-CCCC <-> CCCC-AAAA

    let mi = analyze(
        Cursor::new(&bam),
        &Config {
            umi_tag: UmiTag::Mi,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(mi.tagged_records, 2); // only r1 (1/A) and r2 (1/B)
    assert_eq!(mi.untagged_records, 3);
    assert_eq!(mi.distinct_families, 2);
    assert_eq!(mi.duplex_families, 1); // stem "1" has /A and /B

    let auto = analyze(
        Cursor::new(&bam),
        &Config {
            umi_tag: UmiTag::Auto,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    // r1->1/A, r2->1/B, r3->AAAA-CCCC, r4->GGGG, r7->untagged
    assert_eq!(auto.tagged_records, 4);
    assert_eq!(auto.distinct_families, 4);
    assert_eq!(auto.duplex_families, 1);
}

#[test]
fn config_group_by_primary_only_exclude_unmapped_and_min_mapq() {
    let bam = build_synthetic_umi_bam();

    // group_by = CoordAndTag splits r1 (pos 100) and r3 (pos 200) even though both have RX=AAAA-CCCC
    let by_coord = analyze(
        Cursor::new(&bam),
        &Config {
            group_by: GroupBy::CoordAndTag,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(by_coord.distinct_families, 4);
    assert_eq!(by_coord.singleton_families, 4);
    assert_eq!(by_coord.multi_read_families, 0);

    // primary_only = false includes secondary (r5) and supplementary/qcfail (r6)
    let all_records = analyze(
        Cursor::new(&bam),
        &Config {
            primary_only: false,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(all_records.eligible_records, 7);
    assert_eq!(all_records.skipped_records, 0);
    assert_eq!(all_records.tagged_records, 5);

    // exclude_unmapped = true drops r4
    let mapped_only = analyze(
        Cursor::new(&bam),
        &Config {
            exclude_unmapped: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(mapped_only.eligible_records, 4);
    assert_eq!(mapped_only.tagged_records, 3);

    // min_mapq = 1 excludes MAPQ=0 (r4) AND MAPQ=255 unavailable sentinel (r3)
    let mapq_filtered = analyze(
        Cursor::new(&bam),
        &Config {
            min_mapq: 1,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(mapq_filtered.eligible_records, 3); // r1(60), r2(50), r7(40)
    assert_eq!(mapq_filtered.tagged_records, 2);
}

#[test]
fn require_bgzf_eof_accepts_or_rejects_stripped_eof() {
    assert!(SAMPLE_BAM.ends_with(&BGZF_EOF_BLOCK));
    let stripped = &SAMPLE_BAM[..SAMPLE_BAM.len() - BGZF_EOF_BLOCK.len()];

    let ok = analyze(Cursor::new(stripped), &Config::default(), Limits::default()).unwrap();
    assert!(!ok.bgzf_eof_present);

    let err = analyze(
        Cursor::new(stripped),
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
    assert!(!err.is_limit());
}

#[test]
fn parse_config_covers_all_fields_and_rejects_invalid_inputs() {
    let parsed = parse_config(
        br#"{
            "umiTag": "auto",
            "groupBy": "coord_and_tag",
            "primaryOnly": false,
            "excludeUnmapped": true,
            "minMapq": 30,
            "requireBgzfEof": true
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.umi_tag, UmiTag::Auto);
    assert_eq!(parsed.group_by, GroupBy::CoordAndTag);
    assert!(!parsed.primary_only);
    assert!(parsed.exclude_unmapped);
    assert_eq!(parsed.min_mapq, 30);
    assert!(parsed.require_bgzf_eof);
    assert_eq!(UmiTag::Rx.as_str(), "RX");
    assert_eq!(UmiTag::Mi.as_str(), "MI");
    assert_eq!(UmiTag::Auto.as_str(), "auto");
    assert_eq!(GroupBy::TagOnly.as_str(), "tag_only");
    assert_eq!(GroupBy::CoordAndTag.as_str(), "coord_and_tag");

    assert_eq!(parse_config(b"{}").unwrap(), Config::default());

    for bad in [
        &b"{\"unknown\":true}"[..],
        &b"{\"umiTag\":\"RX\",\"umiTag\":\"MI\"}"[..],
        &b"{\"umiTag\":\"ZZ\"}"[..],
        &b"{\"groupBy\":\"bad\"}"[..],
        &b"{\"minMapq\":256}"[..],
        &b"{\"primaryOnly\":1}"[..],
        &b"{} trailing"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_config");
        assert!(!err.is_limit());
        assert!(err.record_index().is_none());
    }
}

#[test]
fn error_kinds_for_limits_threads_and_corrupt_bam() {
    // threads == 0
    let err = analyze(
        Cursor::new(SAMPLE_BAM),
        &Config::default(),
        Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_config");

    // max_families limit
    let err = analyze(
        Cursor::new(SAMPLE_BAM),
        &Config::default(),
        Limits::new(1024 * 1024, 1),
    )
    .unwrap_err();
    assert!(matches!(err, Error::TooManyFamilies { limit: 1 }));
    assert_eq!(err.kind_name(), "too_many_families");
    assert!(err.is_limit());
    assert!(!err.to_string().is_empty());

    // max_decompressed_bytes limit
    let err = analyze(
        Cursor::new(SAMPLE_BAM),
        &Config::default(),
        Limits::new(16, 100),
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Non-gzip / corrupt input
    let err = analyze(
        Cursor::new(b"@HD\tVN:1.6\n"),
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert!(!err.is_limit());

    // Truncated BGZF input
    let err = analyze(
        Cursor::new(&SAMPLE_BAM[..20]),
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert!(!err.is_limit());
}

#[test]
fn chunk_boundary_invariance_reader_push_stream_and_split_bgzf_blocks() {
    let bam = build_synthetic_umi_bam();
    let cfg = Config {
        umi_tag: UmiTag::Auto,
        group_by: GroupBy::CoordAndTag,
        ..Config::default()
    };
    let baseline = analyze(Cursor::new(&bam), &cfg, Limits::default()).unwrap();

    // 1. One-byte Read chunks
    let one_byte = analyze(OneByteReader::new(&bam), &cfg, Limits::default()).unwrap();
    assert_eq!(one_byte, baseline);

    // 2. Multi-BGZF-block re-chunked every 19 uncompressed bytes (splits header & every record across BGZF blocks)
    let raw = inflate_all_bgzf(&bam);
    let split_bgzf = rechunk_bgzf(&raw, 19, true);
    let from_split = analyze(Cursor::new(&split_bgzf), &cfg, Limits::default()).unwrap();
    assert_eq!(from_split, baseline);

    // 3. Push stream fed 1 byte at a time over the split-BGZF stream
    let mut stream = BamUmiStatsStream::new(cfg.clone(), Limits::default());
    for byte in split_bgzf.chunks(1) {
        stream.push(byte).unwrap();
    }
    let streamed = stream.finish().unwrap();
    assert_eq!(streamed, baseline);

    // 4. Push stream with require_bgzf_eof on EOF-stripped split-BGZF fails closed
    let stripped = rechunk_bgzf(&raw, 19, false);
    let mut strict_stream = BamUmiStatsStream::new(
        Config {
            require_bgzf_eof: true,
            ..cfg
        },
        Limits::default(),
    );
    for chunk in stripped.chunks(7) {
        strict_stream.push(chunk).unwrap();
    }
    let err = strict_stream.finish().unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
}

#[test]
fn format_ratio_6dp_round_half_to_even_edges() {
    assert_eq!(format_ratio_6dp(0, 1), "0.000000");
    assert_eq!(format_ratio_6dp(1, 1), "1.000000");
    assert_eq!(format_ratio_6dp(1, 2_000_000), "0.000000"); // 0.0000005 -> even 0
    assert_eq!(format_ratio_6dp(3, 2_000_000), "0.000002"); // 0.0000015 -> even 2
    assert_eq!(format_ratio_6dp(2, 3), "0.666667");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_bgzf_matches_single_threaded_deterministically() {
    let raw = inflate_all_bgzf(&build_synthetic_umi_bam());
    let multi_block = rechunk_bgzf(&raw, 23, true);
    let cfg = Config::default();
    let t1 = analyze(
        Cursor::new(&multi_block),
        &cfg,
        Limits::default().with_threads(1),
    )
    .unwrap();
    let t2 = analyze(
        Cursor::new(&multi_block),
        &cfg,
        Limits::default().with_threads(2),
    )
    .unwrap();
    assert_eq!(t1, t2);
}
