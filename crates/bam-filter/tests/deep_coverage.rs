#![forbid(unsafe_code)]

use std::io::{self, Cursor, Read};

use moonwater_bam_filter::{
    filter_to_vec, format_error_json, parse_config, BamFilterStream, ChromMismatchPolicy, Config,
    Error, Limits, Region,
};
use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, probe_bgzf_block_len, BamReader, BamRecordBuf,
    BamRecordWriteRef, BamWriter, BgzfHeaderStatus, ReferenceSeq, BGZF_EOF_BLOCK, FLAG_DUPLICATE,
    FLAG_PAIRED, FLAG_PROPER_PAIR, FLAG_SECONDARY,
};

const SAMPLE_BAM: &[u8] = include_bytes!("../fixtures/sample.bam");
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
            probe_bgzf_block_len(&bgzf[pos..]).expect("valid bgzf header")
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

type RecordSummary = (String, u16, u8, u32, Vec<[u8; 2]>);

fn read_all_records(bam: &[u8]) -> Vec<RecordSummary> {
    let mut r = BamReader::new(Cursor::new(bam), Limits::default()).expect("open bam");
    let mut rec = BamRecordBuf::new();
    let mut out = Vec::new();
    while r.next_record(&mut rec).expect("next record") {
        let name = String::from_utf8_lossy(rec.read_name_bytes()).into_owned();
        let tags: Vec<[u8; 2]> = rec.aux_raw_iter().map(|f| f.expect("aux").tag).collect();
        out.push((name, rec.flag(), rec.mapq(), rec.l_seq(), tags));
    }
    out
}

fn build_empty_header_only_bam() -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 5000,
    }];
    let w = BamWriter::new(
        Vec::new(),
        b"@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:5000\n",
        &refs,
        1,
    )
    .expect("writer");
    w.finish().expect("finish")
}

fn build_synthetic_filter_bam() -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 5000,
    }];
    let mut w = BamWriter::new(
        Vec::new(),
        b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:5000\n",
        &refs,
        1,
    )
    .expect("writer");

    let aux_nm_oq: Vec<u8> = [
        b"NM".as_slice(),
        b"i",
        &1i32.to_le_bytes(),
        b"OQ",
        b"Z",
        b"IIII\0",
        b"RG",
        b"Z",
        b"rg1\0",
    ]
    .concat();

    // r_pass: paired+proper, MAPQ 60, len 8, pos 100..108
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 100,
        mapq: 60,
        bin: 4680,
        flag: FLAG_PAIRED | FLAG_PROPER_PAIR,
        next_ref_id: 0,
        next_pos: 200,
        tlen: 108,
        read_name: b"r_pass",
        cigar: &[8u32 << 4],
        l_seq: 8,
        seq_packed: &[0x12, 0x48, 0x12, 0x48],
        qual: &[35; 8],
        aux: &aux_nm_oq,
    })
    .unwrap();

    // r_mapq255: MAPQ 255 (unavailable sentinel), len 4, pos 120..124
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 120,
        mapq: 255,
        bin: 4680,
        flag: FLAG_PAIRED | FLAG_PROPER_PAIR,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r_mapq255",
        cigar: &[4u32 << 4],
        l_seq: 4,
        seq_packed: &[0x12, 0x48],
        qual: &[35; 4],
        aux: &aux_nm_oq,
    })
    .unwrap();

    // r_dup_sec: duplicate+secondary, MAPQ 60, len 8, pos 500..508
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 500,
        mapq: 60,
        bin: 4680,
        flag: FLAG_DUPLICATE | FLAG_SECONDARY,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"r_dup_sec",
        cigar: &[8u32 << 4],
        l_seq: 8,
        seq_packed: &[0x12, 0x48, 0x12, 0x48],
        qual: &[35; 8],
        aux: &aux_nm_oq,
    })
    .unwrap();

    w.finish().expect("finish")
}

#[test]
fn empty_header_only_bam_emits_valid_header_only_bam() {
    let empty = build_empty_header_only_bam();
    let out = filter_to_vec(Cursor::new(&empty), &Config::default(), Limits::default()).unwrap();
    assert!(out.ends_with(&BGZF_EOF_BLOCK));
    assert!(read_all_records(&out).is_empty());
}

#[test]
fn all_filter_config_fields_behave_per_contract() {
    let bam = build_synthetic_filter_bam();

    // include_flags + exclude_flags + min_mapq (excludes 255!) + min_read_length + regions + keep_tags + compression_level
    let cfg = Config {
        include_flags: FLAG_PAIRED | FLAG_PROPER_PAIR,
        exclude_flags: FLAG_DUPLICATE | FLAG_SECONDARY,
        min_mapq: 20,
        min_read_length: 6,
        regions: Some(vec![Region {
            chrom: "chr1".to_string(),
            start: 95,
            end: 105,
        }]),
        chrom_mismatch_policy: ChromMismatchPolicy::Reject,
        strip_tags: None,
        keep_tags: Some(vec![*b"RG"]),
        compression_level: 0,
        require_bgzf_eof: true,
    };
    let out = filter_to_vec(Cursor::new(&bam), &cfg, Limits::default()).unwrap();
    let recs = read_all_records(&out);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].0, "r_pass");
    assert_eq!(recs[0].4, vec![*b"RG"]);

    // min_mapq == 0 permits MAPQ=255; strip_tags drops OQ and keeps NM+RG
    let cfg_strip = Config {
        min_mapq: 0,
        exclude_flags: FLAG_SECONDARY,
        strip_tags: Some(vec![*b"OQ"]),
        compression_level: 9,
        ..Config::default()
    };
    let out_strip = filter_to_vec(Cursor::new(&bam), &cfg_strip, Limits::default()).unwrap();
    let recs_strip = read_all_records(&out_strip);
    assert_eq!(recs_strip.len(), 2);
    assert_eq!(recs_strip[0].4, vec![*b"NM", *b"RG"]);
    assert_eq!(recs_strip[1].0, "r_mapq255");

    // Some([]) regions drops all records cleanly
    let cfg_empty_regions = Config {
        regions: Some(vec![]),
        ..Config::default()
    };
    let out_none = filter_to_vec(Cursor::new(&bam), &cfg_empty_regions, Limits::default()).unwrap();
    assert!(read_all_records(&out_none).is_empty());
}

#[test]
fn chrom_mismatch_policy_reject_vs_ignore() {
    let bam = build_synthetic_filter_bam(); // header has chr1
    let reject_cfg = Config {
        regions: Some(vec![Region {
            chrom: "1".to_string(),
            start: 0,
            end: 500,
        }]),
        chrom_mismatch_policy: ChromMismatchPolicy::Reject,
        ..Config::default()
    };
    let err = filter_to_vec(Cursor::new(&bam), &reject_cfg, Limits::default()).unwrap_err();
    assert!(matches!(err, Error::ChromNamingMismatch));
    assert_eq!(err.kind_name(), "chrom_naming_mismatch");
    assert_eq!(err.exit_code(), 2);
    assert!(!err.is_limit());
    assert!(format_error_json(&err).contains("chrom_naming_mismatch"));

    let ignore_cfg = Config {
        chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
        ..reject_cfg
    };
    let out = filter_to_vec(Cursor::new(&bam), &ignore_cfg, Limits::default()).unwrap();
    assert!(read_all_records(&out).is_empty());
}

#[test]
fn parse_config_covers_all_fields_and_error_cases() {
    let parsed = parse_config(
        br#"{
            "includeFlags": 3,
            "excludeFlags": 3844,
            "minMapq": 30,
            "minReadLength": 50,
            "regions": [{"chrom": "chr1", "start": 10, "end": 200}],
            "chromMismatchPolicy": "ignore",
            "keepTags": ["RG", "NM"],
            "compressionLevel": 3,
            "requireBgzfEof": true
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.include_flags, 3);
    assert_eq!(parsed.exclude_flags, 3844);
    assert_eq!(parsed.min_mapq, 30);
    assert_eq!(parsed.min_read_length, 50);
    assert_eq!(parsed.chrom_mismatch_policy, ChromMismatchPolicy::Ignore);
    assert_eq!(parsed.keep_tags, Some(vec![*b"RG", *b"NM"]));
    assert_eq!(parsed.compression_level, 3);
    assert!(parsed.require_bgzf_eof);
    assert_eq!(ChromMismatchPolicy::Reject.as_str(), "reject");
    assert_eq!(ChromMismatchPolicy::from_config_str("nope"), None);

    for bad in [
        &b"{\"stripTags\":[\"OQ\"],\"keepTags\":[\"RG\"]}"[..],
        &b"{\"compressionLevel\":10}"[..],
        &b"{\"regions\":[{\"chrom\":\"\",\"start\":0,\"end\":10}]}"[..],
        &b"{\"regions\":[{\"chrom\":\"chr1\",\"start\":10,\"end\":10}]}"[..],
        &b"{\"stripTags\":[\"TOOLONG\"]}"[..],
        &b"{\"chromMismatchPolicy\":\"bad\"}"[..],
        &b"{\"unknownKey\":1}"[..],
        &b"{\"minMapq\":10,\"minMapq\":20}"[..],
        &b"{\"minMapq\":256}"[..],
        &[0xff],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_config");
        assert_eq!(err.exit_code(), 3);
        assert!(format_error_json(&err).contains("invalid_config"));
    }
}

#[test]
fn error_kinds_corrupt_bam_missing_eof_and_limits() {
    // Plain SAM instead of BAM
    let err = filter_to_vec(
        Cursor::new(NOT_A_BAM),
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(!err.is_limit());

    // Missing BGZF EOF with require_bgzf_eof = true
    let stripped = &SAMPLE_BAM[..SAMPLE_BAM.len() - BGZF_EOF_BLOCK.len()];
    let err = filter_to_vec(
        Cursor::new(stripped),
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");

    // Truncated BGZF
    let err = filter_to_vec(
        Cursor::new(&SAMPLE_BAM[..18]),
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert!(!err.is_limit());

    // Decompressed size limit
    let err = filter_to_vec(
        Cursor::new(SAMPLE_BAM),
        &Config::default(),
        Limits {
            max_decompressed_bytes: 16,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Zero threads
    let err = filter_to_vec(
        Cursor::new(SAMPLE_BAM),
        &Config::default(),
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
    let bam = build_synthetic_filter_bam();
    let cfg = Config {
        min_mapq: 20,
        strip_tags: Some(vec![*b"OQ"]),
        compression_level: 3,
        ..Config::default()
    };
    let baseline = filter_to_vec(Cursor::new(&bam), &cfg, Limits::default()).unwrap();

    // 1. OneByteReader
    let one_byte = filter_to_vec(OneByteReader::new(&bam), &cfg, Limits::default()).unwrap();
    assert_eq!(one_byte, baseline);

    // 2. Multi-BGZF-block input split every 17 uncompressed bytes
    let raw = inflate_all_bgzf(&bam);
    let split_bgzf = rechunk_bgzf(&raw, 17, true);
    let from_split = filter_to_vec(Cursor::new(&split_bgzf), &cfg, Limits::default()).unwrap();
    assert_eq!(from_split, baseline);

    // 3. Push-stream fed 1 byte at a time over split-BGZF input
    let mut stream = BamFilterStream::new(cfg, Limits::default()).unwrap();
    let mut streamed = Vec::new();
    for b in split_bgzf.chunks(1) {
        stream.push(b, &mut streamed).unwrap();
    }
    stream.finish(&mut streamed).unwrap();
    assert_eq!(streamed, baseline);
}

#[test]
fn push_stream_enforces_chrom_mismatch_and_missing_eof() {
    let bam = build_synthetic_filter_bam();
    let cfg = Config {
        regions: Some(vec![Region {
            chrom: "1".to_string(),
            start: 0,
            end: 500,
        }]),
        chrom_mismatch_policy: ChromMismatchPolicy::Reject,
        ..Config::default()
    };
    let mut stream = BamFilterStream::new(cfg, Limits::default()).unwrap();
    let mut out = Vec::new();
    let mut saw_err = false;
    for chunk in bam.chunks(11) {
        if let Err(e) = stream.push(chunk, &mut out) {
            assert_eq!(e.kind_name(), "chrom_naming_mismatch");
            saw_err = true;
            break;
        }
    }
    if !saw_err {
        let e = stream.finish(&mut out).unwrap_err();
        assert_eq!(e.kind_name(), "chrom_naming_mismatch");
    }
    assert!(out.is_empty());

    // Missing EOF via push stream
    let stripped = &bam[..bam.len() - BGZF_EOF_BLOCK.len()];
    let mut eof_stream = BamFilterStream::new(
        Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    let mut out2 = Vec::new();
    eof_stream.push(stripped, &mut out2).unwrap();
    let err = eof_stream.finish(&mut out2).unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_filter_matches_single_threaded_bytes() {
    let raw = inflate_all_bgzf(&build_synthetic_filter_bam());
    let split_bgzf = rechunk_bgzf(&raw, 21, true);
    let cfg = Config {
        exclude_flags: FLAG_SECONDARY,
        ..Config::default()
    };
    let t1 = filter_to_vec(
        Cursor::new(&split_bgzf),
        &cfg,
        Limits {
            threads: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    let t2 = filter_to_vec(
        Cursor::new(&split_bgzf),
        &cfg,
        Limits {
            threads: 2,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(t1, t2);
}
