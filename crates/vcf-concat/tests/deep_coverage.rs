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

    let err = concat_slices(&[s, s2], &Config::default(), Limits::new(1024 * 1024, 2)).unwrap_err();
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
    let err =
        concat_slices(&[crlf1, gzip_magic], &Config::default(), Limits::default()).unwrap_err();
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

#[test]
fn redacts_phi_in_errors_hardens_json_and_maps_header_too_large_to_exit_4() {
    let s1 = concat!(
        "##fileformat=VCFv4.2\n",
        "##INFO=<ID=SECRET_TAG,Number=1,Type=Integer,Description=\"d\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tPATIENT_ALPHA\n",
        "SECRET_CHR\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n",
    )
    .as_bytes();
    let s2_sample = concat!(
        "##fileformat=VCFv4.2\n",
        "##INFO=<ID=SECRET_TAG,Number=1,Type=Integer,Description=\"d\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tPATIENT_BETA\n",
        "SECRET_CHR\t20\t.\tC\tT\t50\tPASS\t.\tGT\t0/1\n",
    )
    .as_bytes();
    let err_samp =
        concat_slices(&[s1, s2_sample], &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err_samp.kind_name(), "sample_header_mismatch");
    let msg_samp = err_samp.to_string();
    assert!(!msg_samp.contains("PATIENT_ALPHA") && !msg_samp.contains("PATIENT_BETA"));

    let s2_def = concat!(
        "##fileformat=VCFv4.2\n",
        "##INFO=<ID=SECRET_TAG,Number=.,Type=String,Description=\"d\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tPATIENT_ALPHA\n",
        "SECRET_CHR\t20\t.\tC\tT\t50\tPASS\t.\tGT\t0/1\n",
    )
    .as_bytes();
    let err_def = concat_slices(&[s1, s2_def], &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err_def.kind_name(), "header_definition_conflict");
    assert!(!err_def.to_string().contains("SECRET_TAG"));

    let s2_ov = concat!(
        "##fileformat=VCFv4.2\n",
        "##INFO=<ID=SECRET_TAG,Number=1,Type=Integer,Description=\"d\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tPATIENT_ALPHA\n",
        "SECRET_CHR\t5\t.\tC\tT\t50\tPASS\t.\tGT\t0/1\n",
    )
    .as_bytes();
    let err_ov = concat_slices(&[s1, s2_ov], &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err_ov.kind_name(), "overlapping_shards");
    assert!(!err_ov.to_string().contains("SECRET_CHR"));

    // JSON depth limit, duplicate key, and unpaired surrogate rejection.
    let deep = format!("{{\"x\":{}{}}}", "[".repeat(70), "]".repeat(70));
    assert_eq!(parse_config(deep.as_bytes()).unwrap_err().exit_code(), 3);
    assert_eq!(
        parse_config(br#"{"allowOverlaps":true,"allowOverlaps":false}"#)
            .unwrap_err()
            .exit_code(),
        3
    );
    assert_eq!(
        parse_config(br#"{"\uD800":true}"#).unwrap_err().exit_code(),
        3
    );
    assert_eq!(
        parse_config(br#"{"\uD83D\uDE00":true}"#)
            .unwrap_err()
            .exit_code(),
        3
    );

    // HeaderTooLarge maps to exit 4.
    let lim = Limits::default().with_max_header_bytes(16);
    let err_hdr = concat_slices(&[s1], &Config::default(), lim).unwrap_err();
    assert_eq!(err_hdr.kind_name(), "header_too_large");
    assert_eq!(err_hdr.exit_code(), 4);
    assert!(err_hdr.is_limit());

    // SplitMix64 fuzzing never panics.
    let mut state: u64 = 0xC04C_A700_0001_2026;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    for _ in 0..64 {
        let mut m = s1.to_vec();
        let idx = (next_u64() as usize) % m.len();
        m[idx] = (next_u64() & 0xff) as u8;
        let _ = concat_slices(&[m.as_slice()], &Config::default(), Limits::default());
    }
}
