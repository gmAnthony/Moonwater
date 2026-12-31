//! Deep edge-case and golden tests for `moonwater.vcf-query@0.1.0`.

use moonwater_vcf_query::{parse_config, query_vcf_bytes, Limits, VcfQueryStream};

const SAMPLE_VCF: &[u8] = include_bytes!("../fixtures/sample.vcf");
const EXPECTED_LONG: &[u8] = include_bytes!("../fixtures/expected-long.tsv");
const EXPECTED_WIDE: &[u8] = include_bytes!("../fixtures/expected-wide.tsv");

#[test]
fn golden_long_and_wide_fixtures_match_verbatim() {
    let cfg_long = parse_config(
        br#"{"columns":["CHROM","POS","SAMPLE","INFO/DP","INFO/SOMATIC","FORMAT/GT","FORMAT/AF"],"sampleMode":"long"}"#,
    )
    .unwrap();
    let got_long = query_vcf_bytes(SAMPLE_VCF, &cfg_long, &Limits::default()).unwrap();
    assert_eq!(got_long, EXPECTED_LONG);

    let cfg_wide = parse_config(
        br#"{"columns":["CHROM","POS","REF","ALT","INFO/DP","FORMAT/GT","FORMAT/AF"],"sampleMode":"wide"}"#,
    )
    .unwrap();
    let got_wide = query_vcf_bytes(SAMPLE_VCF, &cfg_wide, &Limits::default()).unwrap();
    assert_eq!(got_wide, EXPECTED_WIDE);
}

#[test]
fn header_only_vcf_emits_header_and_validates_samples_and_tags() {
    let hdr_only = b"\
##fileformat=VCFv4.2
##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">
##FORMAT=<ID=GT,Number=1,Type=String,Description=\"GT\">
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2
";
    let cfg = parse_config(
        br#"{"columns":["CHROM","POS","INFO/DP","FORMAT/GT"],"sampleMode":"wide","allowUndeclaredTags":false}"#,
    )
    .unwrap();
    let got = query_vcf_bytes(hdr_only, &cfg, &Limits::default()).unwrap();
    assert_eq!(got, b"CHROM\tPOS\tINFO/DP\tS1:GT\tS2:GT\n");

    let cfg_no_hdr = parse_config(br#"{"columns":["CHROM","POS"],"includeHeader":false}"#).unwrap();
    let got_empty = query_vcf_bytes(hdr_only, &cfg_no_hdr, &Limits::default()).unwrap();
    assert!(got_empty.is_empty());

    let cfg_bad_tag =
        parse_config(br#"{"columns":["CHROM","INFO/MISSING"],"allowUndeclaredTags":false}"#)
            .unwrap();
    assert_eq!(
        query_vcf_bytes(hdr_only, &cfg_bad_tag, &Limits::default())
            .unwrap_err()
            .kind_name(),
        "undeclared_tag"
    );
}

#[test]
fn rejects_compressed_input_and_enforces_limits() {
    let gzip_magic = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
    let cfg = parse_config(b"{}").unwrap();
    let err = query_vcf_bytes(gzip_magic, &cfg, &Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "compressed_input");
    assert_eq!(err.exit_code(), 2);

    let err_lim = query_vcf_bytes(SAMPLE_VCF, &cfg, &Limits::new(1024 * 1024, 2)).unwrap_err();
    assert_eq!(err_lim.kind_name(), "too_many_records");
    assert_eq!(err_lim.exit_code(), 4);
}

#[test]
fn crlf_and_missing_trailing_newline_streaming_parity() {
    let crlf = b"##fileformat=VCFv4.2\r\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\nchr1\t42\t.\tA\tT\t.\tPASS\tDP=7";
    let cfg =
        parse_config(br#"{"columns":["CHROM","POS","INFO/DP","INFO/NOPE"],"missingValue":"NA"}"#)
            .unwrap();
    let expected = b"CHROM\tPOS\tINFO/DP\tINFO/NOPE\nchr1\t42\t7\tNA\n";

    let mut stream = VcfQueryStream::new(cfg, Limits::default()).unwrap();
    let mut out = Vec::new();
    for b in crlf.chunks(1) {
        stream.push(b, &mut out).unwrap();
    }
    let count = stream.finish(&mut out).unwrap();
    assert_eq!(count, 1);
    assert_eq!(out, expected);
}

#[test]
fn rejects_invalid_utf8_and_header_too_large_and_fuzzes_without_panics() {
    let mut bad_utf8 =
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t.\tPASS\tNOTE=".to_vec();
    bad_utf8.extend_from_slice(&[0xff, 0xfe]);
    bad_utf8.push(b'\n');
    let cfg = parse_config(br#"{"columns":["CHROM","POS","INFO/NOTE"]}"#).unwrap();
    let err = query_vcf_bytes(&bad_utf8, &cfg, &Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "invalid_utf8");
    assert_eq!(err.exit_code(), 2);

    let lim = Limits::default().with_max_header_bytes(16);
    let hdr_err = query_vcf_bytes(SAMPLE_VCF, &cfg, &lim).unwrap_err();
    assert_eq!(hdr_err.kind_name(), "header_too_large");
    assert_eq!(hdr_err.exit_code(), 4);

    let mut state: u64 = 0x090E_2100_0001_2026;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    for _ in 0..80 {
        let mut m = SAMPLE_VCF.to_vec();
        let idx = (next_u64() as usize) % m.len();
        m[idx] = (next_u64() & 0xff) as u8;
        let _ = query_vcf_bytes(&m, &cfg, &Limits::default());
    }
}
