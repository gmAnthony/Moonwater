//! Streaming 1-byte parity, early `push_regions` limit rejection, and exact
//! CRLF `max_line_bytes` tests on `SharedLineFeed` VCF header/body for
//! `moonwater-vcf-bed-intersect`.

#![forbid(unsafe_code)]

use moonwater_bedio::ErrorKind as BedErrorKind;
use moonwater_vcf_bed_intersect::{
    intersect_vcf_bed, ChromMismatchPolicy, Config, Error, Limits, Mode, VcfBedIntersectStream,
};
use moonwater_vcfio::ErrorKind as VcfErrorKind;

#[test]
fn push_stream_one_byte_parity_early_regions_limit_and_crlf_boundary() {
    let bed = b"chr1\t11\t20\texon1\r\n";
    let vcf = concat!(
        "##fileformat=VCFv4.2\r\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n",
        "chr1\t10\trs_del\tATG\tA\t90\tPASS\t.\r\n",
        "chr1\t11\trs_adj\tC\tT\t80\tPASS\t.\r\n",
    )
    .as_bytes();
    let cfg = Config::new(Mode::Keep, ChromMismatchPolicy::Reject);

    let mut expected = Vec::new();
    intersect_vcf_bed(vcf, bed.as_slice(), &mut expected, &cfg, &Limits::default()).unwrap();

    // 1-byte streaming parity across both ports.
    let mut s = VcfBedIntersectStream::new(cfg, Limits::default());
    for c in bed.chunks(1) {
        s.push_regions(c).unwrap();
    }
    s.end_regions().unwrap();
    let mut got = Vec::new();
    for c in vcf.chunks(1) {
        s.push_variants(c, &mut got).unwrap();
    }
    s.end_variants(&mut got).unwrap();
    s.finish().unwrap();
    assert_eq!(got, expected);

    // Early TooManyRecords during push_regions BEFORE end_regions, plus sticky poison.
    let mut s2 = VcfBedIntersectStream::new(cfg, Limits::new(1024, 1));
    let err = s2.push_regions(b"chr1\t0\t10\nchr1\t20\t30\n").unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::BedIo(e) if matches!(e.kind(), BedErrorKind::TooManyRecords { .. })
    ));
    assert!(matches!(
        s2.push_regions(b"").unwrap_err(),
        Error::InvalidConfig(_)
    ));
    assert!(matches!(
        s2.end_regions().unwrap_err(),
        Error::InvalidConfig(_)
    ));

    // Exact CRLF max_line_bytes on streaming VCF header (#CHROM len = 38) & body (len = 38).
    let max_hdr = b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO".len(); // 38
    assert_eq!(max_hdr, 38);
    let body_line = b"chr1\t10\trs_del\tATG\tA\t90\tPASS\tDP=123456";
    assert_eq!(body_line.len(), 38);
    let mut vcf_exact =
        b"##fileformat=VCFv4.2\r\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n".to_vec();
    vcf_exact.extend_from_slice(body_line);
    vcf_exact.extend_from_slice(b"\r\n");

    let exact_lim = Limits::new(max_hdr, 100);
    for chunk_sz in [1usize, 7, vcf_exact.len()] {
        let mut s3 = VcfBedIntersectStream::new(cfg, exact_lim);
        s3.push_regions(bed).unwrap();
        s3.end_regions().unwrap();
        let mut out = Vec::new();
        for c in vcf_exact.chunks(chunk_sz) {
            s3.push_variants(c, &mut out).unwrap();
        }
        s3.end_variants(&mut out).unwrap();
        s3.finish().unwrap();
        assert!(!out.is_empty(), "chunk_sz={chunk_sz}");
    }

    // One byte tighter on header must return LineTooLong (never panic in SharedLineFeed).
    let mut s4 = VcfBedIntersectStream::new(cfg, Limits::new(max_hdr - 1, 100));
    s4.push_regions(bed).unwrap();
    s4.end_regions().unwrap();
    let mut out = Vec::new();
    let mut err_hdr = None;
    for c in vcf_exact.chunks(1) {
        if let Err(e) = s4.push_variants(c, &mut out) {
            err_hdr = Some(e);
            break;
        }
    }
    let e = err_hdr.expect("expected line_too_long on CRLF header");
    assert!(e.is_limit());
    assert!(matches!(
        e,
        Error::VcfIo(ve) if matches!(ve.kind(), VcfErrorKind::LineTooLong { .. })
    ));

    // Body line of `max_hdr` + `\rX\n` fails cleanly without panic.
    let mut vcf_crx =
        b"##fileformat=VCFv4.2\r\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n".to_vec();
    vcf_crx.extend_from_slice(body_line);
    vcf_crx.extend_from_slice(b"\rX\n");
    let mut s5 = VcfBedIntersectStream::new(cfg, exact_lim);
    s5.push_regions(bed).unwrap();
    s5.end_regions().unwrap();
    let mut err_body = None;
    for c in vcf_crx.chunks(1) {
        if let Err(e) = s5.push_variants(c, &mut out) {
            err_body = Some(e);
            break;
        }
    }
    let eb = err_body.expect("expected line_too_long on CRLF body overflow");
    assert!(eb.is_limit());
    assert!(matches!(
        eb,
        Error::VcfIo(ve) if matches!(ve.kind(), VcfErrorKind::LineTooLong { .. })
    ));
}
