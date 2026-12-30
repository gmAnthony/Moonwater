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
