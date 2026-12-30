use moonwater_vcf_concat::{concat_slices, parse_config, Config, Limits, VcfConcatStream};

#[test]
fn rejects_reappearing_chrom_across_three_shards() {
    let s1 = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t10\t.\tA\tG\t50\tPASS\t.\n",
    )
    .as_bytes();
    let s2 = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr2\t10\t.\tC\tT\t50\tPASS\t.\n",
    )
    .as_bytes();
    let s3 = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t20\t.\tG\tA\t50\tPASS\t.\n",
    )
    .as_bytes();

    let err = concat_slices(&[s1, s2, s3], &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "overlapping_shards");
    assert_eq!(err.exit_code(), 2);

    let cfg = parse_config(br#"{"allowOverlaps":true}"#).unwrap();
    let out = concat_slices(&[s1, s2, s3], &cfg, Limits::default()).unwrap();
    assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 5);
}

#[test]
fn enforces_cumulative_record_limit_and_max_items_limit() {
    let s = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t10\t.\tA\tG\t50\tPASS\t.\n",
        "chr1\t20\t.\tC\tT\t50\tPASS\t.\n",
    )
    .as_bytes();
    let s2 = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t30\t.\tG\tA\t50\tPASS\t.\n",
    )
    .as_bytes();

    let err = concat_slices(&[s, s2], &Config::default(), Limits::new(1024 * 1024, 2))
        .unwrap_err();
    assert_eq!(err.kind_name(), "too_many_records");
    assert_eq!(err.exit_code(), 4);
    assert!(err.is_limit());

    let mut stream = VcfConcatStream::with_max_items(Config::default(), Limits::default(), 1);
    let mut out = Vec::new();
    stream.push(s, &mut out).unwrap();
    stream.end_item(&mut out).unwrap();
    let err = stream.push(s2, &mut out).unwrap_err();
    assert_eq!(err.kind_name(), "too_many_items");
    assert_eq!(err.exit_code(), 4);
}

#[test]
fn normalizes_crlf_and_handles_missing_trailing_newline_and_compressed_rejection() {
    let crlf1 = b"##fileformat=VCFv4.2\r\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\nchr1\t10\t.\tA\tG\t50\tPASS\t.";
    let crlf2 = b"##fileformat=VCFv4.2\r\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\nchr1\t20\t.\tC\tT\t50\tPASS\t.";
    let out = concat_slices(&[crlf1, crlf2], &Config::default(), Limits::default()).unwrap();
    assert_eq!(
        out,
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t50\tPASS\t.\nchr1\t20\t.\tC\tT\t50\tPASS\t.\n"
    );

    let gzip_magic = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
    let err = concat_slices(&[crlf1, gzip_magic], &Config::default(), Limits::default())
        .unwrap_err();
    assert_eq!(err.kind_name(), "compressed_input");
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn detects_format_definition_conflict_and_unterminated_item() {
    let s1 = concat!(
        "##fileformat=VCFv4.2\n",
        "##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Sample depth, comma ok\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t10\t.\tA\tG\t50\tPASS\t.\tDP\t20\n",
    )
    .as_bytes();
    let s2 = concat!(
        "##fileformat=VCFv4.2\n",
        "##FORMAT=<ID=DP,Number=.,Type=Integer,Description=\"Variable depth\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t20\t.\tC\tT\t50\tPASS\t.\tDP\t30\n",
    )
    .as_bytes();

    let err = concat_slices(&[s1, s2], &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "header_definition_conflict");

    let mut stream = VcfConcatStream::new(Config::default(), Limits::default());
    let mut out = Vec::new();
    stream.push(s1, &mut out).unwrap();
    let err = stream.finish(&mut out).unwrap_err();
    assert_eq!(err.kind_name(), "unterminated_stream_item");
    assert_eq!(err.exit_code(), 3);
}
