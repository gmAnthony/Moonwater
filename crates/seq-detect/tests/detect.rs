//! Conformance and edge-case tests for `moonwater.seq-detect` v0.1.0.

use std::io::BufReader;

use moonwater_seq_detect::{
    detect_format, parse_config, Compression, Config, Detection, Error, Format, Limits,
};

fn detect_slice(input: &[u8]) -> Detection {
    let det = detect_format(input, &Config::default(), &Limits::default()).unwrap();
    // Verify 1-byte BufReader invariance on every test input.
    let chunked = detect_format(
        BufReader::with_capacity(1, input),
        &Config::default(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(det, chunked, "1-byte BufReader diverged from slice input");
    det
}

#[test]
fn detects_plain_fasta_and_fastq_reading_only_one_byte() {
    let fa = detect_slice(b">contig_1\nACGTACGT\n");
    assert_eq!(
        fa,
        Detection {
            format: Format::Fasta,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 1,
        }
    );
    assert_eq!(
        std::str::from_utf8(&fa.to_canonical_json()).unwrap(),
        r#"{"bytesInspected":1,"compression":null,"format":"fasta","leadingEmptyLines":0}"#
    );

    let fq = detect_slice(b"@read_1\nACGT\n+\nIIII\n");
    assert_eq!(
        fq,
        Detection {
            format: Format::Fastq,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 1,
        }
    );
    assert_eq!(
        std::str::from_utf8(&fq.to_canonical_json()).unwrap(),
        r#"{"bytesInspected":1,"compression":null,"format":"fastq","leadingEmptyLines":0}"#
    );
}

#[test]
fn detects_leading_lf_and_crlf_empty_lines() {
    let fa = detect_slice(b"\n\r\n\n>seq\nACGT\n");
    assert_eq!(
        fa,
        Detection {
            format: Format::Fasta,
            compression: None,
            leading_empty_lines: 3,
            bytes_inspected: 5,
        }
    );

    let fq = detect_slice(b"\r\n\r\n@r1\nA\n+\nI\n");
    assert_eq!(
        fq,
        Detection {
            format: Format::Fastq,
            compression: None,
            leading_empty_lines: 2,
            bytes_inspected: 5,
        }
    );

    let empty = detect_slice(b"");
    assert_eq!(
        empty,
        Detection {
            format: Format::Empty,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 0,
        }
    );

    let blank_only = detect_slice(b"\n\r\n");
    assert_eq!(
        blank_only,
        Detection {
            format: Format::Empty,
            compression: None,
            leading_empty_lines: 2,
            bytes_inspected: 3,
        }
    );
}

#[test]
fn detects_all_four_compressed_container_signatures() {
    let cases: &[(&[u8], Compression, u64)] = &[
        (&[0x1f, 0x8b, 0x08, 0x00, 0xff], Compression::Gzip, 2),
        (b"BZh91AY&SY", Compression::Bzip2, 3),
        (&[0x28, 0xb5, 0x2f, 0xfd, 0x00], Compression::Zstd, 4),
        (
            &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00, 0x00],
            Compression::Xz,
            6,
        ),
    ];

    for &(payload, codec, expected_bytes) in cases {
        let det = detect_slice(payload);
        assert_eq!(
            det,
            Detection {
                format: Format::Compressed,
                compression: Some(codec),
                leading_empty_lines: 0,
                bytes_inspected: expected_bytes,
            }
        );
    }
}

#[test]
fn classifies_truncated_or_mismatched_magic_and_non_empty_prefixes_as_unknown() {
    // Partial / mismatched compressed magics stop on first mismatch or EOF.
    assert_eq!(
        detect_slice(&[0x1f]),
        Detection {
            format: Format::Unknown,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 1,
        }
    );
    assert_eq!(
        detect_slice(&[0x1f, 0x00, 0x8b]),
        Detection {
            format: Format::Unknown,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 2,
        }
    );
    assert_eq!(
        detect_slice(b"BZx"),
        Detection {
            format: Format::Unknown,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 3,
        }
    );
    assert_eq!(
        detect_slice(&[0xfd, 0x37, 0x7a]),
        Detection {
            format: Format::Unknown,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 3,
        }
    );

    // Compressed magic after a blank line is NOT compressed at offset 0 -> unknown.
    assert_eq!(
        detect_slice(&[b'\n', 0x1f, 0x8b]),
        Detection {
            format: Format::Unknown,
            compression: None,
            leading_empty_lines: 1,
            bytes_inspected: 2,
        }
    );

    // Leading spaces, tabs, bare CR, comments, and UTF-8 BOM are unknown.
    assert_eq!(detect_slice(b" >a\nACGT\n").format, Format::Unknown);
    assert_eq!(detect_slice(b"\t@r1\nA\n+\nI\n").format, Format::Unknown);
    assert_eq!(detect_slice(b";comment\n>a\n").format, Format::Unknown);
    assert_eq!(detect_slice(b"\r>a\n").format, Format::Unknown);
    assert_eq!(detect_slice(b"\r").format, Format::Unknown);
    assert_eq!(detect_slice(b"\xef\xbb\xbf>a\n").format, Format::Unknown);
}

#[test]
fn enforces_max_leading_empty_lines_limit() {
    let ok = detect_format(&b"\n\n>a\n"[..], &Config::default(), &Limits::new(2)).unwrap();
    assert_eq!(ok.format, Format::Fasta);
    assert_eq!(ok.leading_empty_lines, 2);

    let err = detect_format(&b"\n\n\n>a\n"[..], &Config::default(), &Limits::new(2)).unwrap_err();
    assert!(err.is_limit());
    assert!(matches!(err, Error::TooManyLeadingEmptyLines { limit: 2 }));

    let err_crlf =
        detect_format(&b"\r\n\r\n@r\n"[..], &Config::default(), &Limits::new(1)).unwrap_err();
    assert!(err_crlf.is_limit());
}

#[test]
fn config_parser_accepts_only_empty_json_object() {
    assert_eq!(parse_config(b"{}").unwrap(), Config {});
    assert_eq!(parse_config(b"  { \n\t } \r\n").unwrap(), Config {});

    assert!(parse_config(b"").is_err());
    assert!(parse_config(b"[]").is_err());
    assert!(parse_config(b"{} trailing").is_err());
    assert!(parse_config(br#"{"format":"fasta"}"#).is_err());
    assert!(parse_config(&[0xff, 0xfe]).is_err());
}
