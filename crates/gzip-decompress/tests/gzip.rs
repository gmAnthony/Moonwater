//! Conformance and robustness tests for `moonwater-gzip-decompress`.

use std::io::{self, BufReader, Read};

use moonwater_gzip_decompress::{
    decompress, decompress_to_vec, parse_config, Config, Error, Limits,
};

const SAMPLE_FA_GZ: &[u8] = include_bytes!("../fixtures/sample.fa.gz");
const EXPECTED_SAMPLE_FA: &[u8] = include_bytes!("../fixtures/expected-sample.fa");
const BGZF_MULTI_GZ: &[u8] = include_bytes!("../fixtures/bgzf-multi.bed.gz");
const EXPECTED_BGZF_MULTI: &[u8] = include_bytes!("../fixtures/expected-bgzf-multi.bed");
const INVALID_PLAIN: &[u8] = include_bytes!("../fixtures/invalid-plain.txt");
const INVALID_TRUNCATED: &[u8] = include_bytes!("../fixtures/invalid-truncated.gz");
const INVALID_CORRUPT_CRC: &[u8] = include_bytes!("../fixtures/invalid-corrupt-crc.gz");
const INVALID_TRAILING_GARBAGE: &[u8] = include_bytes!("../fixtures/invalid-trailing-garbage.gz");

#[test]
fn decompresses_single_member_gzip_exact() {
    let (out, report) =
        decompress_to_vec(SAMPLE_FA_GZ, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, EXPECTED_SAMPLE_FA);
    assert_eq!(report.input_bytes, SAMPLE_FA_GZ.len() as u64);
    assert_eq!(report.output_bytes, EXPECTED_SAMPLE_FA.len() as u64);
    assert_eq!(
        String::from_utf8(report.to_canonical_json()).unwrap(),
        format!(
            "{{\"inputBytes\":{},\"outputBytes\":{}}}",
            SAMPLE_FA_GZ.len(),
            EXPECTED_SAMPLE_FA.len()
        )
    );
}

#[test]
fn decompresses_multi_member_bgzf_with_eof_block_exact() {
    let (out, report) =
        decompress_to_vec(BGZF_MULTI_GZ, &Config::default(), &Limits::default()).unwrap();
    assert_eq!(out, EXPECTED_BGZF_MULTI);
    assert_eq!(report.input_bytes, BGZF_MULTI_GZ.len() as u64);
    assert_eq!(report.output_bytes, EXPECTED_BGZF_MULTI.len() as u64);
}

#[test]
fn chunk_invariance_with_one_byte_reader() {
    struct OneByteReader<'a>(&'a [u8]);
    impl Read for OneByteReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }

    for (gz, expected) in [
        (SAMPLE_FA_GZ, EXPECTED_SAMPLE_FA),
        (BGZF_MULTI_GZ, EXPECTED_BGZF_MULTI),
    ] {
        let mut out = Vec::new();
        let report = decompress(
            BufReader::with_capacity(1, OneByteReader(gz)),
            &mut out,
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(out, expected);
        assert_eq!(report.output_bytes, expected.len() as u64);
    }
}

#[test]
fn rejects_empty_input_with_exit_code_2() {
    let err = decompress_to_vec(b"", &Config::default(), &Limits::default()).unwrap_err();
    assert!(matches!(err, Error::EmptyInput));
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "empty_input");
}

#[test]
fn rejects_plain_text_truncated_corrupt_crc_and_trailing_garbage() {
    for (name, bytes) in [
        ("single_byte", &[0x1fu8][..]),
        ("plain_text", INVALID_PLAIN),
        ("truncated", INVALID_TRUNCATED),
        ("corrupt_crc", INVALID_CORRUPT_CRC),
        ("trailing_garbage", INVALID_TRAILING_GARBAGE),
    ] {
        let err = decompress_to_vec(bytes, &Config::default(), &Limits::default())
            .expect_err(&format!("{name} must be rejected"));
        assert!(
            matches!(err, Error::InvalidGzip(_)),
            "{name} produced unexpected error: {err:?}"
        );
        assert_eq!(err.exit_code(), 2, "{name} exit code");
        assert_eq!(err.kind_name(), "invalid_gzip", "{name} kind");
    }
}

#[test]
fn enforces_max_output_bytes_without_truncating() {
    // Exact boundary succeeds.
    let exact = decompress_to_vec(
        SAMPLE_FA_GZ,
        &Config::default(),
        &Limits::new(EXPECTED_SAMPLE_FA.len()),
    )
    .unwrap();
    assert_eq!(exact.0, EXPECTED_SAMPLE_FA);

    // One byte below exact output fails with exit code 4 (OutputTooLarge).
    let err = decompress_to_vec(
        SAMPLE_FA_GZ,
        &Config::default(),
        &Limits::new(EXPECTED_SAMPLE_FA.len() - 1),
    )
    .unwrap_err();
    assert!(matches!(err, Error::OutputTooLarge { .. }));
    assert_eq!(err.exit_code(), 4);
    assert_eq!(err.kind_name(), "output_too_large");
}

#[test]
fn distinguishes_underlying_io_errors_from_invalid_gzip() {
    struct FailingReader {
        prefix: &'static [u8],
        pos: usize,
    }
    impl Read for FailingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos < self.prefix.len() {
                let n = (self.prefix.len() - self.pos).min(buf.len());
                buf[..n].copy_from_slice(&self.prefix[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated reader failure",
            ))
        }
    }

    let reader = FailingReader {
        prefix: &SAMPLE_FA_GZ[..10],
        pos: 0,
    };
    let mut out = Vec::new();
    let err = decompress(reader, &mut out, &Config::default(), &Limits::default()).unwrap_err();
    assert!(
        matches!(err, Error::Io(_)),
        "expected Error::Io, got {err:?}"
    );
    assert_eq!(err.exit_code(), 1);
    assert_eq!(err.kind_name(), "io_error");
}

#[test]
fn config_parser_accepts_empty_object_and_rejects_unknown_keys() {
    assert_eq!(parse_config(b"{}").unwrap(), Config::default());
    assert_eq!(parse_config(b"  { \n\t }  ").unwrap(), Config::default());

    for bad in [
        &b""[..],
        &b"[]"[..],
        &b"{\"allowTrailing\":true}"[..],
        &b"{\"k\":1}"[..],
        &b"{} trailing"[..],
        &[0xff, 0xfe][..],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert_eq!(err.exit_code(), 3);
    }
}
