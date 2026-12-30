//! Deep edge-case, golden-fixture, streaming, and error-contract coverage
//! for `moonwater-fasta-index` (portable across native and `wasm32-wasip1`).

#![forbid(unsafe_code)]

use moonwater_fasta_index::{index_fasta_bytes, parse_config, Config, FastaIndexStream, Limits};

const REF_FA: &[u8] = include_bytes!("../fixtures/reference.fa");
const REF_FAI: &[u8] = include_bytes!("../fixtures/reference.fa.fai");
const EMPTY_FA: &[u8] = include_bytes!("../fixtures/empty-contig.fa");
const EMPTY_FAI: &[u8] = include_bytes!("../fixtures/empty-contig.fa.fai");

#[test]
fn golden_fixtures_match_exact_fai() {
    let out = index_fasta_bytes(REF_FA, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, REF_FAI);

    let cfg = parse_config(br#"{"allowEmptySequences":true}"#).unwrap();
    let out_empty = index_fasta_bytes(EMPTY_FA, &cfg, &Limits::default()).unwrap();
    assert_eq!(out_empty, EMPTY_FAI);
}

#[test]
fn empty_file_emits_empty_fai() {
    let out = index_fasta_bytes(b"", &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, b"");
}

#[test]
fn single_line_no_trailing_newline_at_eof() {
    let fa = b">chr1\nACGTAC";
    let out = index_fasta_bytes(fa, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, b"chr1\t6\t6\t6\t6\n");
}

#[test]
fn crlf_and_tab_header_description_handling() {
    let fa = b">chr1\tdesc\tinfo\r\nACGT\r\nAC\r\n>chr2 extra\r\nTTTT\r\n";
    let out = index_fasta_bytes(fa, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, b"chr1\t6\t17\t4\t6\nchr2\t4\t40\t4\t6\n");
}

#[test]
fn rejects_missing_header_empty_name_invalid_utf8_and_limits() {
    assert_eq!(
        index_fasta_bytes(b"ACGT\n", &Config::default(), &Limits::default())
            .unwrap_err()
            .kind_name(),
        "missing_fasta_header"
    );
    assert_eq!(
        index_fasta_bytes(b"> desc\nACGT\n", &Config::default(), &Limits::default())
            .unwrap_err()
            .kind_name(),
        "empty_sequence_name"
    );
    assert_eq!(
        index_fasta_bytes(b">chr\xFF\nACGT\n", &Config::default(), &Limits::default())
            .unwrap_err()
            .kind_name(),
        "invalid_utf8"
    );
    assert_eq!(
        index_fasta_bytes(REF_FA, &Config::default(), &Limits::new(10, 100))
            .unwrap_err()
            .kind_name(),
        "line_too_long"
    );
    assert_eq!(
        index_fasta_bytes(REF_FA, &Config::default(), &Limits::new(4096, 2))
            .unwrap_err()
            .kind_name(),
        "too_many_records"
    );
    assert!(parse_config(br#"{"unknown":1}"#).is_err());
    assert!(parse_config(br#"{"allowEmptySequences":"yes"}"#).is_err());
}

#[test]
fn one_byte_streaming_matches_golden_and_reports_totals() {
    let mut stream = FastaIndexStream::new(Config::default(), Limits::default());
    let mut out = Vec::new();
    for b in REF_FA.chunks(1) {
        stream.push(b, &mut out).unwrap();
    }
    let report = stream.finish(&mut out).unwrap();
    assert_eq!(out, REF_FAI);
    assert_eq!(report.contig_count, 3);
    assert_eq!(report.total_bases, 45 + 24 + 8);
    assert_eq!(report.bytes_scanned, REF_FA.len() as u64);
}
