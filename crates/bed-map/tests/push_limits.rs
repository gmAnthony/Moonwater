//! Streaming 1-byte parity, early `push_targets` limit rejection, and exact
//! CRLF `max_line_bytes` tests for `moonwater-bed-map`.

#![forbid(unsafe_code)]

use moonwater_bed_map::{map_intervals, BedMapStream, Config, Error, Limits, Operation};
use moonwater_bedio::ErrorKind as BedErrorKind;

#[test]
fn push_stream_one_byte_parity_and_early_targets_limit_poison() {
    let targets = b"chr1\t10\t30\tprobe_a\r\nchr1\t50\t70\tprobe_b\n";
    let values = b"chr1\t12\t13\t0.25\r\nchr1\t20\t21\t0.75\r\n";
    let cfg = Config {
        operation: Operation::Mean,
        ..Config::default()
    };

    let mut expected = Vec::new();
    map_intervals(
        targets.as_slice(),
        values.as_slice(),
        &mut expected,
        &cfg,
        &Limits::default(),
    )
    .unwrap();

    let mut stream = BedMapStream::new(cfg.clone(), Limits::default()).unwrap();
    for c in targets.chunks(1) {
        stream.push_targets(c).unwrap();
    }
    stream.end_targets().unwrap();
    for c in values.chunks(1) {
        stream.push_values(c).unwrap();
    }
    stream.end_values().unwrap();
    let mut got = Vec::new();
    stream.finish(&mut got).unwrap();
    assert_eq!(got, expected);

    // Early TooManyRecords during push_targets BEFORE end_targets, plus sticky poison.
    let mut s2 = BedMapStream::new(cfg.clone(), Limits::new(1024, 1)).unwrap();
    let err = s2.push_targets(targets).unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(
        err,
        Error::BedIo { source, .. } if matches!(source.kind(), BedErrorKind::TooManyRecords { .. })
    ));
    assert!(matches!(
        s2.push_targets(b"").unwrap_err(),
        Error::InvalidConfig(_)
    ));
    assert!(matches!(
        s2.end_targets().unwrap_err(),
        Error::InvalidConfig(_)
    ));

    // Exact CRLF max_line_bytes parity on both targets and values (content len = 19).
    let t_exact = b"chr1\t10\t30\tprobe_aa\r\n"; // content len 19
    let v_exact = b"chr1\t12\t13\t0.250000\r\n"; // content len 19
    assert_eq!(t_exact.len() - 2, 19);
    assert_eq!(v_exact.len() - 2, 19);
    let exact_lim = Limits::new(19, 10);
    for chunk_sz in [1usize, 5, t_exact.len()] {
        let mut s3 = BedMapStream::new(cfg.clone(), exact_lim).unwrap();
        for c in t_exact.chunks(chunk_sz) {
            s3.push_targets(c).unwrap();
        }
        s3.end_targets().unwrap();
        for c in v_exact.chunks(chunk_sz) {
            s3.push_values(c).unwrap();
        }
        s3.end_values().unwrap();
        let mut out = Vec::new();
        s3.finish(&mut out).unwrap();
        assert_eq!(out, b"chr1\t10\t30\tprobe_aa\t0.250000\n");
    }

    // One byte tighter rejects both targets and values cleanly.
    let tight_lim = Limits::new(18, 10);
    let mut s4 = BedMapStream::new(cfg.clone(), tight_lim).unwrap();
    let err_t = s4.push_targets(t_exact).unwrap_err();
    assert!(err_t.is_limit());
    assert!(matches!(
        err_t,
        Error::BedIo { source, .. } if matches!(source.kind(), BedErrorKind::LineTooLong { .. })
    ));

    let mut s5 = BedMapStream::new(cfg, exact_lim).unwrap();
    s5.push_targets(b"chr1\t10\t30\ta\r\n").unwrap();
    s5.end_targets().unwrap();
    let err_v = s5.push_values(b"chr1\t12\t13\t0.250000X\r\n").unwrap_err();
    assert!(err_v.is_limit());
    assert!(matches!(
        err_v,
        Error::BedIo { source, .. } if matches!(source.kind(), BedErrorKind::LineTooLong { .. })
    ));
}
