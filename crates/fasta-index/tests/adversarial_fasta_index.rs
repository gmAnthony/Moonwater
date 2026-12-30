//! Adversarial tests for `moonwater-fasta-index`:
//! - CRLF/LF `max_line_bytes` parity at `limit`, `limit+1`, split `\r\n`, and `cap + \rX\n`
//! - `InvalidSequenceByte` (0x21..=0x7E) PHI-safe error check
//! - Sticky `AfterError` poison on `FastaIndexStream`
//! - RFC 8259 `\uXXXX` and UTF-16 surrogate pair decoding in `parse_config`

#![forbid(unsafe_code)]

use moonwater_fasta_index::{index_fasta_bytes, parse_config, Config, FastaIndexStream, Limits};

#[test]
fn crlf_max_line_bytes_matches_lf_and_rejects_trailing_extra_bytes() {
    let lf = b">chr1\nACGTAC\nGTAC\n"; // max content len 6
    let crlf = b">chr1\r\nACGTAC\r\nGTAC\r\n"; // max content len 6 + \r
    let expected_lf = index_fasta_bytes(lf, &Config::default(), &Limits::new(6, 100)).unwrap();
    let expected_crlf = index_fasta_bytes(crlf, &Config::default(), &Limits::new(6, 100)).unwrap();
    assert_eq!(expected_lf, b"chr1\t10\t6\t6\t7\n");
    assert_eq!(expected_crlf, b"chr1\t10\t7\t6\t8\n");

    // 1-byte push splits `\r\n` right at `cap`.
    for chunk_sz in [1usize, 3, 7, crlf.len()] {
        let mut s = FastaIndexStream::new(Config::default(), Limits::new(6, 100));
        let mut out = Vec::new();
        for c in crlf.chunks(chunk_sz) {
            s.push(c, &mut out).unwrap();
        }
        s.finish(&mut out).unwrap();
        assert_eq!(out, expected_crlf, "chunk_sz={chunk_sz}");
    }

    // `limit = 5` rejects both LF and CRLF with `line_too_long` (exit 4).
    for input in [&lf[..], &crlf[..]] {
        let err = index_fasta_bytes(input, &Config::default(), &Limits::new(5, 100)).unwrap_err();
        assert_eq!(err.kind_name(), "line_too_long");
        assert_eq!(err.exit_code(), 4);
    }

    // `cap` + `\r` + `X` + `\n` rejected.
    let cr_x = b">chr1\nACGTAC\rX\n";
    for chunk_sz in [1usize, 7, cr_x.len()] {
        let mut s = FastaIndexStream::new(Config::default(), Limits::new(6, 100));
        let mut out = Vec::new();
        let mut err = None;
        for c in cr_x.chunks(chunk_sz) {
            if let Err(e) = s.push(c, &mut out) {
                err = Some(e);
                break;
            }
        }
        assert_eq!(err.unwrap().kind_name(), "line_too_long");
    }
}

#[test]
fn rejects_non_graphic_sequence_bytes_phi_safely_and_poisons_stream() {
    for bad in [b' ', b'\t', 0x00u8, 0x07u8, 0x7fu8, 0x80u8, 0xffu8] {
        let mut fa = b">chr1\nAC".to_vec();
        fa.push(bad);
        fa.extend_from_slice(b"GT\n");
        let err = index_fasta_bytes(&fa, &Config::default(), &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_sequence_byte", "bad=0x{bad:02x}");
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.line(), Some(2));
        assert_eq!(err.record(), Some(0));
        // Must not echo raw sequence payload.
        assert!(!err.to_string().contains("AC"));
    }

    let mut s = FastaIndexStream::new(Config::default(), Limits::default());
    let mut out = Vec::new();
    let e1 = s.push(b">chr1\nAC GT\n", &mut out).unwrap_err();
    assert_eq!(e1.kind_name(), "invalid_sequence_byte");
    let e2 = s.push(b"ACGT\n", &mut out).unwrap_err();
    assert_eq!(e2.kind_name(), "after_error");
    assert_eq!(e2.exit_code(), 2);
    let e3 = s.finish(&mut out).unwrap_err();
    assert_eq!(e3.kind_name(), "after_error");
    assert_eq!(e3.exit_code(), 2);
}

#[test]
fn config_json_supports_bmp_escapes_and_rejects_unpaired_surrogates() {
    let cfg = parse_config(br#"{"\u0061llowEmptySequences":true}"#).unwrap();
    assert!(cfg.allow_empty_sequences);
    // Valid surrogate pair parses cleanly to unknown key (exit 3), not panic.
    let err = parse_config(br#"{"\uD83D\uDE00":true}"#).unwrap_err();
    assert_eq!(err.exit_code(), 3);
    assert!(err.to_string().contains('\u{1F600}'));
    assert_eq!(
        parse_config(br#"{"\uD800":true}"#).unwrap_err().exit_code(),
        3
    );
    assert_eq!(
        parse_config(br#"{"\uDC00":true}"#).unwrap_err().exit_code(),
        3
    );
    assert_eq!(
        parse_config(br#"{"\uZZZZ":true}"#).unwrap_err().exit_code(),
        3
    );
}
