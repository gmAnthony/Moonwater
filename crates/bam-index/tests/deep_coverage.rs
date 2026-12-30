#![forbid(unsafe_code)]

use std::io::{self, Cursor, Read};

use moonwater_bam_index::{
    index_reader, index_to_vec, parse_config, reg2bin, BamIndexStream, Config, Error, IndexFormat,
    Limits, BAI_MAX_COORD,
};
use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, probe_bgzf_block_len, BamRecordWriteRef,
    BamWriter, BgzfHeaderStatus, ReferenceSeq, BGZF_EOF_BLOCK, FLAG_UNMAPPED,
};

const SAMPLE_BAM: &[u8] = include_bytes!("../fixtures/sample.bam");
const SAMPLE_BAI: &[u8] = include_bytes!("../fixtures/sample.bam.bai");
const SAMPLE_CSI: &[u8] = include_bytes!("../fixtures/sample.bam.csi");
const DORADO_UNALIGNED_BAM: &[u8] = include_bytes!("../fixtures/dorado_unaligned.bam");
const DORADO_UNALIGNED_BAI: &[u8] = include_bytes!("../fixtures/dorado_unaligned.bam.bai");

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

fn build_bam_with_records(refs: &[ReferenceSeq], records: &[(i32, i32, u16)]) -> Vec<u8> {
    let mut header = String::from("@HD\tVN:1.6\tSO:coordinate\n");
    for r in refs {
        header.push_str(&format!("@SQ\tSN:{}\tLN:{}\n", r.name, r.length));
    }
    let mut w = BamWriter::new(Vec::new(), header.as_bytes(), refs, 1).expect("writer");
    let cigar_mapped = [4u32 << 4];
    let seq = [0x12u8, 0x48u8];
    let qual = [30u8; 4];
    for (idx, &(ref_id, pos, flag)) in records.iter().enumerate() {
        let name = format!("r{idx}");
        let is_unmapped = (flag & FLAG_UNMAPPED) != 0;
        w.write_record_parts(&BamRecordWriteRef {
            ref_id,
            pos,
            mapq: if is_unmapped { 0 } else { 60 },
            bin: 4680,
            flag,
            next_ref_id: -1,
            next_pos: -1,
            tlen: 0,
            read_name: name.as_bytes(),
            cigar: if is_unmapped { &[] } else { &cigar_mapped },
            l_seq: 4,
            seq_packed: &seq,
            qual: &qual,
            aux: &[],
        })
        .unwrap();
    }
    w.finish().expect("finish")
}

#[test]
fn empty_header_only_and_unaligned_bams_index_cleanly() {
    // Unaligned n_ref == 0 BAM matches golden BAI
    let bai = index_to_vec(DORADO_UNALIGNED_BAM, &Config::default(), Limits::default()).unwrap();
    assert_eq!(bai, DORADO_UNALIGNED_BAI);

    // Header-only BAM with 2 references and 0 records (both BAI and CSI)
    let refs = vec![
        ReferenceSeq {
            name: "chr1".to_string(),
            length: 10_000,
        },
        ReferenceSeq {
            name: "chr2".to_string(),
            length: 20_000,
        },
    ];
    let empty_bam = build_bam_with_records(&refs, &[]);
    let mut out_bai = Vec::new();
    let stats = index_reader(
        Cursor::new(&empty_bam),
        &mut out_bai,
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(stats.reference_count, 2);
    assert_eq!(stats.total_records, 0);
    assert_eq!(stats.mapped_records, 0);
    assert!(out_bai.starts_with(b"BAI\x01"));

    let csi_cfg = Config {
        format: IndexFormat::Csi,
        min_shift: 14,
        depth: 5,
        compression_level: 1,
        require_bgzf_eof: true,
    };
    let out_csi = index_to_vec(&empty_bam, &csi_cfg, Limits::default()).unwrap();
    assert!(out_csi.ends_with(&BGZF_EOF_BLOCK));
}

#[test]
fn csi_geometry_and_compression_levels_work_across_valid_ranges() {
    // Default BAI and CSI match fixture goldens
    assert_eq!(
        index_to_vec(SAMPLE_BAM, &Config::default(), Limits::default()).unwrap(),
        SAMPLE_BAI
    );
    let default_csi = Config {
        format: IndexFormat::Csi,
        ..Config::default()
    };
    assert_eq!(
        index_to_vec(SAMPLE_BAM, &default_csi, Limits::default()).unwrap(),
        SAMPLE_CSI
    );

    // Custom CSI geometry (min_shift=16, depth=6, compression_level=0 and 9)
    for level in [0u32, 9] {
        let cfg = Config {
            format: IndexFormat::Csi,
            min_shift: 16,
            depth: 6,
            compression_level: level,
            require_bgzf_eof: true,
        };
        let bytes = index_to_vec(SAMPLE_BAM, &cfg, Limits::default()).unwrap();
        assert!(bytes.ends_with(&BGZF_EOF_BLOCK));
        let raw = inflate_all_bgzf(&bytes);
        assert_eq!(&raw[..4], b"CSI\x01");
        assert_eq!(i32::from_le_bytes(raw[4..8].try_into().unwrap()), 16);
        assert_eq!(i32::from_le_bytes(raw[8..12].try_into().unwrap()), 6);
    }

    // reg2bin helper sanity
    assert_eq!(reg2bin(0, 1, 14, 5), 4681);
    assert_eq!(Config::default().max_coord(), BAI_MAX_COORD);
    assert_eq!(IndexFormat::Bai.as_str(), "bai");
    assert_eq!(IndexFormat::Csi.as_str(), "csi");
}

#[test]
fn parse_config_covers_all_fields_and_rejects_invalid_combinations() {
    let parsed = parse_config(
        br#"{
            "format": "csi",
            "minShift": 15,
            "depth": 6,
            "compressionLevel": 3,
            "requireBgzfEof": true
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.format, IndexFormat::Csi);
    assert_eq!(parsed.min_shift, 15);
    assert_eq!(parsed.depth, 6);
    assert_eq!(parsed.compression_level, 3);
    assert!(parsed.require_bgzf_eof);

    for bad in [
        // BAI requires minShift=14, depth=5
        &b"{\"format\":\"bai\",\"minShift\":15}"[..],
        &b"{\"format\":\"bai\",\"depth\":6}"[..],
        // Out of range minShift / depth / sum > 62 / compressionLevel > 9
        &b"{\"format\":\"csi\",\"minShift\":0}"[..],
        &b"{\"format\":\"csi\",\"minShift\":31}"[..],
        &b"{\"format\":\"csi\",\"depth\":0}"[..],
        &b"{\"format\":\"csi\",\"depth\":11}"[..],
        &b"{\"format\":\"csi\",\"minShift\":30,\"depth\":11}"[..],
        &b"{\"format\":\"csi\",\"compressionLevel\":10}"[..],
        &b"{\"format\":\"tbi\"}"[..],
        &b"{\"unknown\":true}"[..],
        &b"{\"format\":\"csi\",\"format\":\"bai\"}"[..],
        &[0xff],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_config");
        assert_eq!(err.exit_code(), 3);
    }

    // Direct Config::validate checks min_shift + 3*depth > 62 (e.g., 30 + 33 -> 30 + 30 = 60 ok, wait 30 + 3*10 = 60; wait 30 + 3*11 hits depth first, so check valid boundary 30+30=60)
    assert!(Config {
        format: IndexFormat::Csi,
        min_shift: 30,
        depth: 10,
        ..Config::default()
    }
    .validate()
    .is_ok());
}

#[test]
fn error_kinds_unsorted_missing_eof_truncated_corrupt_and_coord_limits() {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 100_000,
    }];

    // Unsorted BAM (pos 500 before pos 100 on same ref)
    let unsorted = build_bam_with_records(&refs, &[(0, 500, 0), (0, 100, 0)]);
    let err = index_to_vec(&unsorted, &Config::default(), Limits::default()).unwrap_err();
    assert!(matches!(err, Error::UnsortedBam { record: 2, .. }));
    assert_eq!(err.kind_name(), "unsorted_bam");
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.record_index(), Some(2));

    // Missing BGZF EOF when required
    let stripped = &SAMPLE_BAM[..SAMPLE_BAM.len() - BGZF_EOF_BLOCK.len()];
    let err = index_to_vec(
        stripped,
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::MissingBgzfEof));
    assert_eq!(err.kind_name(), "missing_bgzf_eof");

    // Truncated BGZF input
    let err = index_to_vec(&SAMPLE_BAM[..22], &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Invalid BGZF / plain text
    let err = index_to_vec(b"not a bgzf bam", &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_bgzf");

    // Empty input
    let err = index_to_vec(b"", &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Coordinate exceeds BAI 2^29 limit (reference length > 2^29)
    let huge_refs = vec![ReferenceSeq {
        name: "chrHuge".to_string(),
        length: (BAI_MAX_COORD as u32) + 100,
    }];
    let huge_bam = build_bam_with_records(&huge_refs, &[]);
    let err = index_to_vec(&huge_bam, &Config::default(), Limits::default()).unwrap_err();
    assert!(matches!(err, Error::CoordinateExceedsBaiLimit { .. }));
    assert_eq!(err.kind_name(), "coordinate_exceeds_bai_limit");

    // Coordinate exceeds small CSI geometry limit (min_shift=1, depth=1 -> max_coord = 2^4 = 16)
    let small_csi = Config {
        format: IndexFormat::Csi,
        min_shift: 1,
        depth: 1,
        ..Config::default()
    };
    let err = index_to_vec(SAMPLE_BAM, &small_csi, Limits::default()).unwrap_err();
    assert!(matches!(err, Error::CoordinateExceedsCsiLimit { .. }));
    assert_eq!(err.kind_name(), "coordinate_exceeds_csi_limit");
}

#[test]
fn execution_limits_enforce_header_refs_decompressed_and_output_caps() {
    let err = index_to_vec(SAMPLE_BAM, &Config::default(), Limits::new(16)).unwrap_err();
    assert!(matches!(err, Error::DecompressedTooLarge { .. }));
    assert_eq!(err.kind_name(), "decompressed_too_large");
    assert!(err.is_limit());

    let err = index_to_vec(
        SAMPLE_BAM,
        &Config::default(),
        Limits {
            max_header_text_bytes: 8,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::HeaderTextTooLarge { .. }));
    assert_eq!(err.kind_name(), "header_text_too_large");

    let err = index_to_vec(
        SAMPLE_BAM,
        &Config::default(),
        Limits {
            max_references: 0,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::TooManyReferences { .. }));
    assert_eq!(err.kind_name(), "too_many_references");

    let err = index_to_vec(
        SAMPLE_BAM,
        &Config::default(),
        Limits {
            max_ref_name_bytes: 2,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::RefNameTooLong { .. }));
    assert_eq!(err.kind_name(), "ref_name_too_long");

    let err = index_to_vec(
        SAMPLE_BAM,
        &Config::default(),
        Limits::default().with_max_index_bytes(16),
    )
    .unwrap_err();
    assert!(matches!(err, Error::IndexTooLarge { .. }));
    assert!(err.is_limit());
}

#[test]
fn chunk_boundary_invariance_one_byte_reader_push_stream_and_split_bgzf() {
    // 1. One-byte Read chunks match golden BAI exactly
    let mut out_1b = Vec::new();
    let stats_1b = index_reader(
        OneByteReader::new(SAMPLE_BAM),
        &mut out_1b,
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(out_1b, SAMPLE_BAI);
    assert!(stats_1b.total_records > 0);

    // 2. Push stream fed 1 byte at a time matches golden BAI and CSI
    for (cfg, expected) in [
        (Config::default(), SAMPLE_BAI),
        (
            Config {
                format: IndexFormat::Csi,
                ..Config::default()
            },
            SAMPLE_CSI,
        ),
    ] {
        let mut stream = BamIndexStream::new(cfg, Limits::default()).unwrap();
        for b in SAMPLE_BAM.chunks(1) {
            stream.push(b).unwrap();
        }
        let mut out = Vec::new();
        stream.finish(&mut out).unwrap();
        assert_eq!(out, expected);
    }

    // 3. Multi-BGZF-block BAM where every 17 uncompressed bytes sit in a separate BGZF block
    //    (virtual offsets change because BGZF framing changed, but stats and 1-byte vs full-slice parity must hold)
    let raw = inflate_all_bgzf(SAMPLE_BAM);
    let split_bgzf = rechunk_bgzf(&raw, 17, true);
    let mut full_bai = Vec::new();
    let stats_full = index_reader(
        Cursor::new(&split_bgzf),
        &mut full_bai,
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    let mut stream = BamIndexStream::new(Config::default(), Limits::default()).unwrap();
    for b in split_bgzf.chunks(1) {
        stream.push(b).unwrap();
    }
    let mut streamed_bai = Vec::new();
    let stats_stream = stream.finish(&mut streamed_bai).unwrap();
    assert_eq!(stats_full, stats_stream);
    assert_eq!(stats_full.mapped_records, stats_1b.mapped_records);
    assert_eq!(stats_full.total_records, stats_1b.total_records);
    assert_eq!(full_bai, streamed_bai);
}

#[test]
fn truncated_lying_n_ref_header_fails_closed_without_preallocation_bomb() {
    // 16-byte BAM header claiming n_ref = 5_000_000 with zero reference entries.
    let mut raw = Vec::new();
    raw.extend_from_slice(b"BAM\x01");
    raw.extend_from_slice(&0i32.to_le_bytes()); // l_text = 0
    raw.extend_from_slice(&5_000_000i32.to_le_bytes()); // n_ref = 5M
    let bgzf = rechunk_bgzf(&raw, 65536, true);
    let err = index_to_vec(&bgzf, &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "truncated_input");
}

#[test]
fn csi_high_coordinate_frontier_avoids_dense_ioffset_oom_and_wasm32_trap() {
    // Coordinate near 2^30 - 2 (> 512 MiB BAI ceiling, w_end = 2^29 when min_shift=1).
    let mut raw = Vec::new();
    raw.extend_from_slice(b"BAM\x01");
    raw.extend_from_slice(&0i32.to_le_bytes()); // l_text
    raw.extend_from_slice(&1i32.to_le_bytes()); // n_ref = 1
    raw.extend_from_slice(&5i32.to_le_bytes()); // l_name
    raw.extend_from_slice(b"chr1\0");
    raw.extend_from_slice(&(i32::MAX).to_le_bytes()); // l_ref
                                                      // One mapped record at pos = 1_073_741_824 (2^30), 10M.
    let qname = b"r1\0";
    let cigar = (10u32 << 4).to_le_bytes();
    let seq = [0x12u8; 5];
    let qual = [30u8; 10];
    let block_size = (32 + qname.len() + cigar.len() + seq.len() + qual.len()) as u32;
    raw.extend_from_slice(&block_size.to_le_bytes());
    raw.extend_from_slice(&0i32.to_le_bytes()); // refID
    raw.extend_from_slice(&1_073_741_824i32.to_le_bytes()); // pos
    raw.push(qname.len() as u8);
    raw.push(60); // mapq
    raw.extend_from_slice(&0u16.to_le_bytes()); // bin
    raw.extend_from_slice(&1u16.to_le_bytes()); // n_cigar_op
    raw.extend_from_slice(&0u16.to_le_bytes()); // flag
    raw.extend_from_slice(&10u32.to_le_bytes()); // l_seq
    raw.extend_from_slice(&(-1i32).to_le_bytes()); // next_refID
    raw.extend_from_slice(&(-1i32).to_le_bytes()); // next_pos
    raw.extend_from_slice(&0i32.to_le_bytes()); // tlen
    raw.extend_from_slice(qname);
    raw.extend_from_slice(&cigar);
    raw.extend_from_slice(&seq);
    raw.extend_from_slice(&qual);

    let bgzf = rechunk_bgzf(&raw, 65536, true);
    let cfg = Config {
        format: IndexFormat::Csi,
        min_shift: 1,
        depth: 10,
        compression_level: 6,
        require_bgzf_eof: false,
    };
    let csi = index_to_vec(&bgzf, &cfg, Limits::default()).unwrap();
    assert!(csi.len() < 4096);
    assert!(csi.ends_with(&moonwater_bam_index::BGZF_EOF_BLOCK));
}
