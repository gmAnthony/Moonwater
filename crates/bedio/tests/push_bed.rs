//! Integration tests for `moonwater_bedio::PushBedDecoder` and LF/CRLF `max_line_bytes` parity.

#![forbid(unsafe_code)]

use moonwater_bedio::{BedReader, BedRecord, ErrorKind, Limits, PushBedDecoder, PushBedError};

type BedRow = (String, u64, u64, Vec<u8>);

fn collect_pull(input: &[u8], limits: Limits) -> Result<Vec<BedRow>, ErrorKind> {
    let mut r = BedReader::with_limits(input, limits);
    let mut rec = BedRecord::default();
    let mut out = Vec::new();
    while r.read_record(&mut rec).map_err(|e| e.kind())? {
        out.push((
            rec.chrom.clone(),
            rec.start,
            rec.end,
            r.current_line().to_vec(),
        ));
    }
    Ok(out)
}

fn collect_push(input: &[u8], limits: Limits, chunk_size: usize) -> Result<Vec<BedRow>, ErrorKind> {
    let mut d = PushBedDecoder::with_limits(limits);
    let mut out = Vec::new();
    for chunk in input.chunks(chunk_size.max(1)) {
        d.push(chunk, &mut |rec, raw, _line, _idx| {
            out.push((rec.chrom.clone(), rec.start, rec.end, raw.to_vec()));
            Ok::<(), ()>(())
        })
        .map_err(|e| match e {
            PushBedError::Decode(de) => de.kind(),
            PushBedError::Callback(()) => unreachable!(),
        })?;
    }
    d.finish(&mut |rec, raw, _line, _idx| {
        out.push((rec.chrom.clone(), rec.start, rec.end, raw.to_vec()));
        Ok::<(), ()>(())
    })
    .map_err(|e| match e {
        PushBedError::Decode(de) => de.kind(),
        PushBedError::Callback(()) => unreachable!(),
    })?;
    Ok(out)
}

#[test]
fn push_bed_matches_pull_across_chunk_sizes_and_line_endings() {
    let input = concat!(
        "# comment line\r\n",
        "track name=\"demo\"\n",
        "\r\n",
        "browser position chr1:1-100\r\n",
        "chr1\t0\t10\tfeat1\t100\t+\r\n",
        "chr2\t5\t25\tfeat2\n",
        "chr3\t100\t200",
    )
    .as_bytes();

    let expected = collect_pull(input, Limits::default()).unwrap();
    assert_eq!(expected.len(), 3);
    for chunk in [1usize, 3, 7, input.len()] {
        assert_eq!(
            collect_push(input, Limits::default(), chunk).unwrap(),
            expected,
            "chunk={chunk}"
        );
    }
}

#[test]
fn crlf_max_line_bytes_matches_lf_at_exact_boundary() {
    let lf = b"chr1\t10\t20\n"; // content len 10
    let crlf = b"chr1\t10\t20\r\n"; // content len 10 + trailing CR
    let eof_cr = b"chr1\t10\t20\r"; // content len 10 + trailing CR at EOF
    let exact = Limits::new(10, 100);
    let too_small = Limits::new(9, 100);

    assert_eq!(collect_pull(lf, exact).unwrap().len(), 1);
    assert_eq!(collect_pull(crlf, exact).unwrap().len(), 1);
    assert_eq!(collect_pull(eof_cr, exact).unwrap().len(), 1);
    for chunk in [1usize, 3, 11, 12] {
        assert_eq!(collect_push(lf, exact, chunk).unwrap().len(), 1);
        assert_eq!(collect_push(crlf, exact, chunk).unwrap().len(), 1);
        assert_eq!(collect_push(eof_cr, exact, chunk).unwrap().len(), 1);
    }

    assert_eq!(
        collect_pull(lf, too_small),
        Err(ErrorKind::LineTooLong { limit: 9 })
    );
    assert_eq!(
        collect_pull(crlf, too_small),
        Err(ErrorKind::LineTooLong { limit: 9 })
    );
    for chunk in [1usize, 3, 12] {
        assert_eq!(
            collect_push(lf, too_small, chunk),
            Err(ErrorKind::LineTooLong { limit: 9 })
        );
        assert_eq!(
            collect_push(crlf, too_small, chunk),
            Err(ErrorKind::LineTooLong { limit: 9 })
        );
    }

    // `cap` bytes + `\r` + extra byte before `\n` must fail closed.
    let cr_then_x = b"chr1\t10\t20\rX\n";
    assert_eq!(
        collect_pull(cr_then_x, exact),
        Err(ErrorKind::LineTooLong { limit: 10 })
    );
    for chunk in [1usize, 11, 13] {
        assert_eq!(
            collect_push(cr_then_x, exact, chunk),
            Err(ErrorKind::LineTooLong { limit: 10 })
        );
    }
    // `cap` bytes + `\r\r\n` must fail closed.
    let double_cr = b"chr1\t10\t20\r\r\n";
    assert_eq!(
        collect_pull(double_cr, exact),
        Err(ErrorKind::LineTooLong { limit: 10 })
    );
    for chunk in [1usize, 11, 13] {
        assert_eq!(
            collect_push(double_cr, exact, chunk),
            Err(ErrorKind::LineTooLong { limit: 10 })
        );
    }
}

#[test]
fn rejects_compressed_magic_limits_and_is_sticky_after_error() {
    for magic in [
        &b"\x1f\x8b\x08\x00\x00\x00"[..],
        &b"BZh91AY"[..],
        &b"\x28\xb5\x2f\xfd\x00\x00"[..],
        &b"\xfd7zXZ\x00"[..],
    ] {
        assert_eq!(
            collect_push(magic, Limits::default(), 1),
            Err(ErrorKind::CompressedInput)
        );
        assert_eq!(
            collect_push(magic, Limits::default(), magic.len()),
            Err(ErrorKind::CompressedInput)
        );
    }

    let mut d = PushBedDecoder::with_limits(Limits::new(100, 1));
    let mut seen = 0usize;
    d.push(b"chr1\t0\t10\n", &mut |_, _, _, _| {
        seen += 1;
        Ok::<(), ()>(())
    })
    .unwrap();
    assert_eq!(seen, 1);

    // Second record fails immediately during push().
    let err = d
        .push(b"chr1\t10\t20\n", &mut |_, _, _, _| Ok::<(), ()>(()))
        .unwrap_err();
    match err {
        PushBedError::Decode(e) => assert_eq!(e.kind(), ErrorKind::TooManyRecords { limit: 1 }),
        PushBedError::Callback(()) => unreachable!(),
    }
    // Sticky AfterError on subsequent push() and finish().
    let err2 = d
        .push(b"chr1\t20\t30\n", &mut |_, _, _, _| Ok::<(), ()>(()))
        .unwrap_err();
    match err2 {
        PushBedError::Decode(e) => assert_eq!(e.kind(), ErrorKind::AfterError),
        PushBedError::Callback(()) => unreachable!(),
    }
    let err3 = d.finish(&mut |_, _, _, _| Ok::<(), ()>(())).unwrap_err();
    match err3 {
        PushBedError::Decode(e) => assert_eq!(e.kind(), ErrorKind::AfterError),
        PushBedError::Callback(()) => unreachable!(),
    }
}
