use moonwater_bamio::index::{slice_tabix_region, CsiIndex, GenomicIndex, TbiIndex};
use moonwater_bamio::{compress_bgzf_bytes_into, BGZF_EOF_BLOCK};
use moonwater_tabix_index::{index_to_vec, parse_config, Config, Limits, Preset, TabixIndexStream};

fn make_multi_block_bgzf(chunks: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for c in chunks {
        compress_bgzf_bytes_into(c, 6, &mut out).unwrap();
    }
    out.extend_from_slice(&BGZF_EOF_BLOCK);
    out
}

#[test]
fn round_trips_with_moonwater_bamio_slice_across_bgzf_block_boundaries() {
    // Deliberately split a single VCF line across two BGZF blocks!
    let bgzf = make_multi_block_bgzf(&[
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t100\t.\tA\tG\t50\tPASS\tDP=10\nchr1\t18",
        b"000\t.\tC\tT\t60\tPASS\tDP=20\nchr1\t40000\t.\tA\t<DEL>\t50\tPASS\tEND=45000\nchr2\t500\t.\tG\tA\t70\tPASS\tDP=30\n",
    ]);

    let tbi_bytes = index_to_vec(&bgzf, &Config::new(Preset::Vcf), Limits::default()).unwrap();
    let idx = GenomicIndex::Tbi(TbiIndex::parse(&tbi_bytes).unwrap());

    // Query spanning the split-block variant at chr1:18000
    let mut sliced = Vec::new();
    slice_tabix_region(
        std::io::Cursor::new(&bgzf),
        &idx,
        "chr1",
        Some((17_999, 18_001)),
        false,
        &mut sliced,
        1024 * 1024,
    )
    .unwrap();
    let text = String::from_utf8(sliced).unwrap();
    assert!(text.contains("chr1\t18000\t.\tC\tT"), "got: {text}");
    assert!(!text.contains("chr1\t100\t"));

    // Query overlapping the interior of symbolic <DEL> (chr1:40000..45000)
    let mut sliced_sv = Vec::new();
    slice_tabix_region(
        std::io::Cursor::new(&bgzf),
        &idx,
        "chr1",
        Some((42_000, 43_000)),
        false,
        &mut sliced_sv,
        1024 * 1024,
    )
    .unwrap();
    let text_sv = String::from_utf8(sliced_sv).unwrap();
    assert!(text_sv.contains("END=45000"), "got: {text_sv}");

    // CSI parse + slice check
    let csi_cfg = parse_config(br#"{"preset":"vcf","indexFormat":"csi","depth":6}"#).unwrap();
    let csi_bytes = index_to_vec(&bgzf, &csi_cfg, Limits::default()).unwrap();
    let csi = CsiIndex::parse(&csi_bytes).unwrap();
    assert_eq!(csi.depth, 6);
    assert_eq!(csi.references.len(), 2);
}

#[test]
fn rejects_non_bgzf_missing_eof_and_enforces_limits() {
    // Plain text rejected
    let err = index_to_vec(
        b"chr1\t10\t20\n",
        &Config::new(Preset::Bed),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_bgzf");
    assert_eq!(err.exit_code(), 2);

    // Missing BGZF EOF marker when requireBgzfEof=true
    let mut no_eof = Vec::new();
    compress_bgzf_bytes_into(b"chr1\t10\t20\n", 6, &mut no_eof).unwrap();
    let req_eof = parse_config(br#"{"preset":"bed","requireBgzfEof":true}"#).unwrap();
    let err = index_to_vec(&no_eof, &req_eof, Limits::default()).unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");

    // Line limit enforcement
    let lim = Limits {
        max_line_bytes: 5,
        ..Limits::default()
    };
    let mut bgzf = Vec::new();
    compress_bgzf_bytes_into(b"chr1\t10\t20\n", 6, &mut bgzf).unwrap();
    bgzf.extend_from_slice(&BGZF_EOF_BLOCK);
    let err = index_to_vec(&bgzf, &Config::new(Preset::Bed), lim).unwrap_err();
    assert_eq!(err.kind_name(), "line_too_long");
    assert_eq!(err.exit_code(), 4);
    assert!(err.is_limit());

    // Config validation rejects missing preset & non-default TBI minShift
    assert_eq!(
        parse_config(b"{}").unwrap_err().kind_name(),
        "invalid_config"
    );
    assert_eq!(
        parse_config(br#"{"preset":"bed","indexFormat":"tbi","minShift":15}"#)
            .unwrap_err()
            .kind_name(),
        "invalid_config"
    );

    // Truncated BGZF tail rejected
    let mut s = TabixIndexStream::new(Config::new(Preset::Bed), Limits::default()).unwrap();
    s.push(&bgzf[..bgzf.len() - 5]).unwrap();
    let mut out = Vec::new();
    assert_eq!(
        s.finish(&mut out).unwrap_err().kind_name(),
        "truncated_input"
    );
}

#[test]
fn indexes_gvcf_alt_dot_info_end_and_rejects_ucsc_bed_headers() {
    // gVCF reference block (ALT=. with INFO/END=50000)
    let gvcf = make_multi_block_bgzf(&[
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
          chr1\t1000\t.\tA\t.\t.\t.\tEND=50000\n",
    ]);
    let tbi_bytes = index_to_vec(&gvcf, &Config::new(Preset::Vcf), Limits::default()).unwrap();
    let idx = GenomicIndex::Tbi(TbiIndex::parse(&tbi_bytes).unwrap());
    let mut sliced = Vec::new();
    slice_tabix_region(
        std::io::Cursor::new(&gvcf),
        &idx,
        "chr1",
        Some((25_000, 26_000)),
        false,
        &mut sliced,
        1024 * 1024,
    )
    .unwrap();
    assert!(String::from_utf8(sliced).unwrap().contains("END=50000"));

    // Invalid gVCF INFO/END < POS fails closed
    let bad_gvcf = make_multi_block_bgzf(&[
        b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t1000\t.\tA\t.\t.\t.\tEND=500\n",
    ]);
    assert_eq!(
        index_to_vec(&bad_gvcf, &Config::new(Preset::Vcf), Limits::default())
            .unwrap_err()
            .kind_name(),
        "invalid_record"
    );

    // UCSC track/browser header lines fail closed under Preset::Bed (matching htslib/tabix 1.19)
    let bed = make_multi_block_bgzf(&[b"track name=demo\nchr1\t100\t200\tf1\n"]);
    assert_eq!(
        index_to_vec(&bed, &Config::new(Preset::Bed), Limits::default())
            .unwrap_err()
            .kind_name(),
        "invalid_record"
    );
}

#[test]
fn csi_high_coordinate_frontier_avoids_oom_and_wasm32_trap() {
    let bed = make_multi_block_bgzf(&[b"chr1\t1099511627776\t1099511627786\n"]); // 2^40
    let cfg =
        parse_config(br#"{"preset":"bed","indexFormat":"csi","minShift":14,"depth":10}"#).unwrap();
    let csi = index_to_vec(&bed, &cfg, Limits::default()).unwrap();
    assert!(csi.len() < 4096);
    assert!(csi.ends_with(&BGZF_EOF_BLOCK));

    // Also test minShift=1, depth=10 with coord = 2^30 (would overflow 32-bit usize/GiB dense ioffset)
    let bed2 = make_multi_block_bgzf(&[b"chr1\t1073741824\t1073741834\n"]);
    let cfg2 =
        parse_config(br#"{"preset":"bed","indexFormat":"csi","minShift":1,"depth":10}"#).unwrap();
    let csi2 = index_to_vec(&bed2, &cfg2, Limits::default()).unwrap();
    assert!(csi2.len() < 4096);
    assert!(csi2.ends_with(&BGZF_EOF_BLOCK));
}

#[test]
fn phi_canary_is_redacted_and_json_parser_is_strict() {
    let canary = "PHI_CANARY_TOKEN_99281";
    let cases = [
        (
            Preset::Vcf,
            format!("{canary}\tbadpos\t.\tA\tG\t50\tPASS\t.\n"),
        ),
        (
            Preset::Vcf,
            format!("chr1\t100\t.\tA\t.\t50\tPASS\tEND={canary}\n"),
        ),
        (Preset::Bed, format!("chr1\t{canary}\t200\n")),
        (Preset::Bed, format!("chr1\t100\t{canary}\n")),
        (Preset::Bed, format!("bad {canary}\t100\t200\n")),
        (Preset::Gff, format!("chr1\tsrc\texon\t{canary}\t200\n")),
        (Preset::Gff, format!("chr1\tsrc\texon\t100\t{canary}\n")),
    ];
    for (preset, line) in cases {
        let bgzf = make_multi_block_bgzf(&[line.as_bytes()]);
        let err = index_to_vec(&bgzf, &Config::new(preset), Limits::default()).unwrap_err();
        let msg = err.to_string();
        assert!(!msg.contains(canary), "PHI canary leaked in error: {msg}");
    }
    let unsorted =
        make_multi_block_bgzf(&[format!("{canary}\t200\t300\n{canary}\t100\t150\n").as_bytes()]);
    let err = index_to_vec(&unsorted, &Config::new(Preset::Bed), Limits::default()).unwrap_err();
    assert!(!err.to_string().contains(canary));

    let reappearing =
        make_multi_block_bgzf(&[
            format!("{canary}\t10\t20\nchr2\t10\t20\n{canary}\t30\t40\n").as_bytes(),
        ]);
    let err = index_to_vec(&reappearing, &Config::new(Preset::Bed), Limits::default()).unwrap_err();
    assert!(!err.to_string().contains(canary));

    // Strict JsonParser checks
    assert!(parse_config(br#"{"preset":"vcf","preset":"bed"}"#).is_err());
    assert!(parse_config(br#"{"preset":"\u0076cf"}"#).is_ok());
    assert!(
        parse_config(r#"{"preset":"vcf","é\uD83D\uDE00":1}"#.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("é😀")
    );
    assert!(parse_config(br#"{"preset":"vcf","\uD83D":1}"#)
        .unwrap_err()
        .to_string()
        .contains("surrogate"));
    assert!(parse_config(br#"{"preset":"vcf","minShift":1.2.3}"#)
        .unwrap_err()
        .to_string()
        .contains("expected ',' or '}'"));
    assert!(parse_config(br#"{"preset":"vcf","minShift":1e++9}"#)
        .unwrap_err()
        .to_string()
        .contains("exponent"));
    assert!(parse_config(br#"{"preset":"vcf","minShift":01}"#)
        .unwrap_err()
        .to_string()
        .contains("leading zeros"));
    assert!(parse_config(br#"{"preset":"vcf","minShift":-}"#)
        .unwrap_err()
        .to_string()
        .contains("number"));
    let deep = format!(
        r#"{{"preset":"vcf","unknown":{}{}}}"#,
        "[".repeat(70),
        "]".repeat(70)
    );
    assert!(parse_config(deep.as_bytes())
        .unwrap_err()
        .to_string()
        .contains("depth"));
}
