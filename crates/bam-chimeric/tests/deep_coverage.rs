#![forbid(unsafe_code)]

use std::io::{self, BufReader, Cursor, Read};

use moonwater_bam_chimeric::{
    extract_chimeric, format_fixed6_ratio, parse_config, BamChimericStream, ChromMismatchPolicy,
    Config, Error, EventType, Limits, Strand,
};
use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, probe_bgzf_block_len, BamRecordWriteRef,
    BamWriter, BgzfHeaderStatus, ReferenceSeq, BGZF_EOF_BLOCK, FLAG_SUPPLEMENTARY,
};

const SAMPLE_BAM: &[u8] = include_bytes!("../fixtures/sample.bam");
const GENES_BED: &[u8] = include_bytes!("../fixtures/genes.bed");
const GENES_NO_CHR_BED: &[u8] = include_bytes!("../fixtures/genes-no-chr.bed");
const EMPTY_BED: &[u8] = include_bytes!("../fixtures/empty.bed");
const EXPECTED_DEFAULT: &[u8] = include_bytes!("../fixtures/expected-default.json");
const EXPECTED_EMPTY_GENES: &[u8] = include_bytes!("../fixtures/expected-empty-genes.json");
const EXPECTED_STRANDED_NO_ITD: &[u8] = include_bytes!("../fixtures/expected-stranded-no-itd.json");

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

fn aux_sa(sa_value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + sa_value.len() + 1);
    out.extend_from_slice(b"SAZ");
    out.extend_from_slice(sa_value);
    out.push(0);
    out
}

fn build_header_only_bam() -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 100_000,
    }];
    let w = BamWriter::new(
        Vec::new(),
        b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:100000\n",
        &refs,
        1,
    )
    .expect("writer");
    w.finish().expect("finish")
}

fn build_single_sa_bam(sa_tag: &[u8], flag: u16) -> Vec<u8> {
    let refs = vec![
        ReferenceSeq {
            name: "chr1".to_string(),
            length: 100_000,
        },
        ReferenceSeq {
            name: "chr2".to_string(),
            length: 100_000,
        },
    ];
    let mut w = BamWriter::new(
        Vec::new(),
        b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:100000\n@SQ\tSN:chr2\tLN:100000\n",
        &refs,
        1,
    )
    .expect("writer");
    // 50M50S -> 50 aligned, 50 soft-clipped
    let cigar = [(50u32 << 4), (50u32 << 4) | 4];
    let seq = vec![0x11u8; 50]; // 100 A bases
    let qual = vec![35u8; 100];
    let aux = aux_sa(sa_tag);
    w.write_record_parts(&BamRecordWriteRef {
        ref_id: 0,
        pos: 1000,
        mapq: 60,
        bin: 4680,
        flag,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name: b"chim1",
        cigar: &cigar,
        l_seq: 100,
        seq_packed: &seq,
        qual: &qual,
        aux: &aux,
    })
    .unwrap();
    w.finish().expect("finish")
}

#[test]
fn empty_bam_and_empty_genes_behave_cleanly() {
    let empty_bam = build_header_only_bam();
    let report = extract_chimeric(
        Cursor::new(&empty_bam),
        Cursor::new(EMPTY_BED),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(report.records_scanned, 0);
    assert_eq!(report.eligible_records, 0);
    assert_eq!(report.chimeric_reads, 0);
    assert_eq!(report.candidate_count, 0);
    assert!(report.candidates.is_empty());
    assert!(report.bgzf_eof_present);

    // Sample BAM with empty BED matches golden
    let empty_genes = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(EMPTY_BED),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(empty_genes.to_canonical_json_line(), EXPECTED_EMPTY_GENES);
}

#[test]
fn config_fields_filter_cluster_and_orientation_modes() {
    // Baseline matches golden
    let default_rep = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(default_rep.to_canonical_json_line(), EXPECTED_DEFAULT);

    // allow_same_gene_itd=false + canonicalize_orientation=false matches golden
    let stranded_no_itd = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config {
            allow_same_gene_itd: false,
            canonicalize_orientation: false,
            min_supporting_reads: 1,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        stranded_no_itd.to_canonical_json_line(),
        EXPECTED_STRANDED_NO_ITD
    );

    // High min_mapq / min_aligned_bases / min_clip_bases / min_supporting_reads / min_intrachrom_distance filter out candidates
    let strict_mapq = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config {
            min_mapq: 254,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(strict_mapq.candidate_count, 0);

    let strict_aligned = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config {
            min_aligned_bases: 10_000,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(strict_aligned.candidate_count, 0);

    let strict_clip = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config {
            min_clip_bases: 10_000,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(strict_clip.candidate_count, 0);

    let strict_support = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config {
            min_supporting_reads: 999,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(strict_support.candidate_count, 0);

    // primary_only=false counts supplementary records too
    let supp_bam = build_single_sa_bam(b"chr2,5000,+,50S50M,60,0;", FLAG_SUPPLEMENTARY);
    let primary_only = extract_chimeric(
        Cursor::new(&supp_bam),
        Cursor::new(EMPTY_BED),
        &Config {
            primary_only: true,
            min_supporting_reads: 1,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(primary_only.eligible_records, 0);

    let include_supp = extract_chimeric(
        Cursor::new(&supp_bam),
        Cursor::new(EMPTY_BED),
        &Config {
            primary_only: false,
            min_supporting_reads: 1,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(include_supp.eligible_records, 1);
    assert_eq!(include_supp.candidate_count, 1);
}

#[test]
fn chrom_mismatch_policy_reject_and_ignore() {
    let err = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_NO_CHR_BED),
        &Config {
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::ChromNamingMismatch { .. }));
    assert_eq!(err.kind_name(), "chrom_naming_mismatch");
    assert_eq!(err.exit_code(), 2);

    let ignored = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_NO_CHR_BED),
        &Config {
            chrom_mismatch_policy: ChromMismatchPolicy::Ignore,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap();
    assert!(ignored.candidate_count > 0);
}

#[test]
fn parse_config_covers_all_11_fields_and_invalid_configs() {
    let parsed = parse_config(
        br#"{
            "minMapq": 15,
            "minAlignedBases": 30,
            "minClipBases": 10,
            "clusterDistance": 75,
            "minSupportingReads": 3,
            "minIntrachromDistance": 5000,
            "allowSameGeneItd": false,
            "canonicalizeOrientation": false,
            "primaryOnly": false,
            "chromMismatchPolicy": "ignore",
            "requireBgzfEof": true
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.min_mapq, 15);
    assert_eq!(parsed.min_aligned_bases, 30);
    assert_eq!(parsed.min_clip_bases, 10);
    assert_eq!(parsed.cluster_distance, 75);
    assert_eq!(parsed.min_supporting_reads, 3);
    assert_eq!(parsed.min_intrachrom_distance, 5000);
    assert!(!parsed.allow_same_gene_itd);
    assert!(!parsed.canonicalize_orientation);
    assert!(!parsed.primary_only);
    assert_eq!(parsed.chrom_mismatch_policy, ChromMismatchPolicy::Ignore);
    assert!(parsed.require_bgzf_eof);

    assert_eq!(Strand::Plus.flip(), Strand::Minus);
    assert_eq!(Strand::Minus.as_str(), "-");
    assert_eq!(EventType::SameGeneItd.as_str(), "same_gene_itd");
    assert_eq!(format_fixed6_ratio(1, 0), None);
    assert_eq!(format_fixed6_ratio(1, 2).as_deref(), Some("0.500000"));

    for bad in [
        &b"{\"minAlignedBases\":0}"[..],
        &b"{\"minSupportingReads\":0}"[..],
        &b"{\"minMapq\":256}"[..],
        &b"{\"chromMismatchPolicy\":\"wrong\"}"[..],
        &b"{\"unknown\":1}"[..],
        &b"{\"minMapq\":1,\"minMapq\":2}"[..],
        &b"{} trailing"[..],
        &[0xff],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_config");
        assert_eq!(err.exit_code(), 3);
    }
}

#[test]
fn error_kinds_sa_tags_gene_names_missing_eof_and_limits() {
    // Invalid SA:Z: tag format
    let bad_sa_bam = build_single_sa_bam(b"malformed_sa_entry;", 0);
    let err = extract_chimeric(
        Cursor::new(&bad_sa_bam),
        Cursor::new(EMPTY_BED),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::InvalidSaTag { .. }));
    assert_eq!(err.kind_name(), "invalid_sa_tag");
    assert_eq!(err.exit_code(), 2);
    assert!(err.record_index().is_some());

    // Unknown SA reference name
    let unknown_ref_bam = build_single_sa_bam(b"chrNOPE,5000,+,50S50M,60,0;", 0);
    let err = extract_chimeric(
        Cursor::new(&unknown_ref_bam),
        Cursor::new(EMPTY_BED),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnknownSaReference { .. }));
    assert_eq!(err.kind_name(), "unknown_sa_reference");
    assert_eq!(err.exit_code(), 2);

    // Invalid gene name (non-UTF-8 bytes in BED column 4)
    let err = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(b"chr1\t10\t100\t\xff\xfe\n".as_slice()),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::InvalidGeneName { line: 1, record: 1 }));
    assert_eq!(err.kind_name(), "invalid_gene_name");
    assert_eq!(err.line(), Some(1));

    // Missing BGZF EOF when required
    let stripped = &SAMPLE_BAM[..SAMPLE_BAM.len() - BGZF_EOF_BLOCK.len()];
    let err = extract_chimeric(
        Cursor::new(stripped),
        Cursor::new(GENES_BED),
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");

    // TooManyBreakpoints limit
    let err = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config::default(),
        &Limits::new(10 * 1024 * 1024, 64 * 1024, 1000, 1),
    )
    .unwrap_err();
    assert!(matches!(err, Error::TooManyBreakpoints { limit: 1 }));
    assert_eq!(err.kind_name(), "too_many_breakpoints");
    assert!(err.is_limit());

    // Zero threads
    let err = extract_chimeric(
        Cursor::new(SAMPLE_BAM),
        Cursor::new(GENES_BED),
        &Config::default(),
        &Limits::default().with_threads(0),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_config");
}

#[test]
fn chunk_boundary_invariance_reader_push_stream_and_split_bgzf() {
    let raw = inflate_all_bgzf(SAMPLE_BAM);
    let split_bgzf = rechunk_bgzf(&raw, 19, true);

    // 1. One-byte readers on both BAM and BED + split-BGZF BAM
    let rep_1b = extract_chimeric(
        OneByteReader::new(&split_bgzf),
        BufReader::with_capacity(1, OneByteReader::new(GENES_BED)),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(rep_1b.to_canonical_json_line(), EXPECTED_DEFAULT);

    // 2. Push stream fed 1 byte at a time for both ports
    let mut stream = BamChimericStream::new(Config::default(), Limits::default()).unwrap();
    for b in GENES_BED.chunks(1) {
        stream.push_genes(b).unwrap();
    }
    stream.end_genes().unwrap();
    for b in split_bgzf.chunks(1) {
        stream.push_alignments(b).unwrap();
    }
    stream.end_alignments().unwrap();
    let streamed = stream.finish().unwrap();
    assert_eq!(streamed.to_canonical_json_line(), EXPECTED_DEFAULT);
}

#[test]
fn push_stream_lifecycle_state_machine_rejects_out_of_order_calls() {
    let mut s = BamChimericStream::new(Config::default(), Limits::default()).unwrap();
    // Cannot push alignments before end_genes
    assert_eq!(
        s.push_alignments(b"x").unwrap_err().kind_name(),
        "invalid_config"
    );
    assert_eq!(
        s.end_alignments().unwrap_err().kind_name(),
        "invalid_config"
    );
    s.end_genes().unwrap();
    // Cannot push genes or end_genes twice
    assert_eq!(
        s.push_genes(b"x").unwrap_err().kind_name(),
        "invalid_config"
    );
    assert_eq!(s.end_genes().unwrap_err().kind_name(), "invalid_config");
    // Cannot finish before end_alignments
    assert_eq!(s.finish().unwrap_err().kind_name(), "invalid_config");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_bgzf_matches_single_threaded_report() {
    let raw = inflate_all_bgzf(SAMPLE_BAM);
    let split_bgzf = rechunk_bgzf(&raw, 23, true);
    let t1 = extract_chimeric(
        Cursor::new(&split_bgzf),
        Cursor::new(GENES_BED),
        &Config::default(),
        &Limits::default().with_threads(1),
    )
    .unwrap();
    let t2 = extract_chimeric(
        Cursor::new(&split_bgzf),
        Cursor::new(GENES_BED),
        &Config::default(),
        &Limits::default().with_threads(2),
    )
    .unwrap();
    assert_eq!(t1, t2);
}

#[test]
fn push_genes_enforces_limits_early_and_poisons_stream() {
    let lim_rec = Limits::new(1024 * 1024, 1024 * 1024, 1, 100);
    let mut s = BamChimericStream::new(Config::default(), lim_rec).unwrap();
    let err = s
        .push_genes(b"chr1\t0\t10\tG1\nchr1\t20\t30\tG2\n")
        .unwrap_err();
    assert_eq!(err.kind_name(), "too_many_records");
    assert_eq!(err.exit_code(), 4);
    assert_eq!(s.push_genes(b"").unwrap_err().exit_code(), 3);
    assert_eq!(s.end_genes().unwrap_err().exit_code(), 3);

    let lim_line = Limits::new(1024 * 1024, 8, 100, 100);
    let mut s2 = BamChimericStream::new(Config::default(), lim_line).unwrap();
    let err_line = s2.push_genes(b"chr1\t0\t10\tGENE1\n").unwrap_err();
    assert_eq!(err_line.kind_name(), "line_too_long");
    assert_eq!(err_line.exit_code(), 4);
}
