#![forbid(unsafe_code)]

use std::io::{self, Cursor, Read, Write};

use moonwater_bcf_to_vcf::{
    convert_reader, convert_to_vec, parse_config, BcfToVcfStream, Config, Error, Limits,
};
use moonwater_bcfio::{BcfReader, BgzfWriter, BGZF_EOF_BLOCK};

const SAMPLE_BCF: &[u8] = include_bytes!("../fixtures/sample.bcf");
const EXPECTED_SAMPLE_VCF: &[u8] = include_bytes!("../fixtures/expected-sample.vcf");
const HEADER_ONLY_BCF: &[u8] = include_bytes!("../fixtures/header-only.bcf");
const EXPECTED_HEADER_ONLY_VCF: &[u8] = include_bytes!("../fixtures/expected-header-only.vcf");

struct OneByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> OneByteReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
}

impl Read for OneByteReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }
        buf[0] = self.data[self.pos];
        self.pos += 1;
        Ok(1)
    }
}

struct FailingWriter;

impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "injected write failure",
        ))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Build a valid multi-BGZF-block BCF where raw uncompressed bytes (magic, header, records)
/// are split across tiny BGZF blocks of `block_size` bytes each.
fn rechunk_bcf_via_raw_header_and_records(bcf: &[u8], block_size: usize) -> Vec<u8> {
    // Reconstruct uncompressed BCFv2.2 bytes from the parsed header + raw record buffers.
    let mut reader = BcfReader::new(Cursor::new(bcf), Limits::default()).expect("open bcf");
    let raw_hdr = reader.header().to_bcf_header_text();
    let mut raw = Vec::new();
    raw.extend_from_slice(b"BCF\x02\x02");
    let l_text = (raw_hdr.len() + 1) as u32;
    raw.extend_from_slice(&l_text.to_le_bytes());
    raw.extend_from_slice(raw_hdr.as_bytes());
    raw.push(0);

    let mut rec = moonwater_bcfio::BcfRecordBuf::default();
    while reader.next_record(&mut rec).expect("next record") {
        let l_shared = rec.shared.len() as u32;
        let l_indiv = rec.indiv.len() as u32;
        raw.extend_from_slice(&l_shared.to_le_bytes());
        raw.extend_from_slice(&l_indiv.to_le_bytes());
        raw.extend_from_slice(&rec.shared);
        raw.extend_from_slice(&rec.indiv);
    }

    let mut writer = BgzfWriter::new(Vec::new(), 1).expect("bgzf writer");
    for chunk in raw.chunks(block_size) {
        writer.write_all(chunk).expect("write");
        writer.flush_block().expect("flush bgzf block");
    }
    writer.finish().expect("finish bgzf")
}

#[test]
fn header_only_bcf_converts_with_zero_records() {
    let mut out = Vec::new();
    let stats = convert_reader(
        Cursor::new(HEADER_ONLY_BCF),
        &mut out,
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(stats.records_converted, 0);
    assert!(stats.has_bgzf_eof);
    assert_eq!(out, EXPECTED_HEADER_ONLY_VCF);
}

#[test]
fn strip_idx_attributes_false_preserves_idx_tags() {
    let stripped = convert_to_vec(
        SAMPLE_BCF,
        &Config {
            strip_idx_attributes: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert_eq!(stripped, EXPECTED_SAMPLE_VCF);

    let kept = convert_to_vec(
        SAMPLE_BCF,
        &Config {
            strip_idx_attributes: false,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    let kept_text = std::str::from_utf8(&kept).unwrap();
    assert!(kept_text.contains(",IDX="));
    // Data lines (non-# lines) must be byte-identical regardless of strip_idx_attributes
    let stripped_data: Vec<&str> = std::str::from_utf8(&stripped)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .collect();
    let kept_data: Vec<&str> = kept_text.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(stripped_data, kept_data);
}

#[test]
fn require_bgzf_eof_controls_stripped_eof_handling() {
    assert!(SAMPLE_BCF.ends_with(&BGZF_EOF_BLOCK));
    let stripped = &SAMPLE_BCF[..SAMPLE_BCF.len() - BGZF_EOF_BLOCK.len()];

    let mut out = Vec::new();
    let stats = convert_reader(
        Cursor::new(stripped),
        &mut out,
        &Config {
            require_bgzf_eof: false,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap();
    assert!(!stats.has_bgzf_eof);
    assert_eq!(out, EXPECTED_SAMPLE_VCF);

    let err = convert_to_vec(
        stripped,
        &Config {
            require_bgzf_eof: true,
            ..Config::default()
        },
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
    assert_eq!(err.exit_code(), 2);
    assert!(!err.is_limit());
}

#[test]
fn parse_config_covers_all_fields_and_invalid_inputs() {
    assert_eq!(parse_config(b"").unwrap(), Config::default());
    assert_eq!(parse_config(b"   ").unwrap(), Config::default());
    assert_eq!(parse_config(b"{}").unwrap(), Config::default());

    let cfg = parse_config(br#"{"requireBgzfEof":true,"stripIdxAttributes":false}"#).unwrap();
    assert!(cfg.require_bgzf_eof);
    assert!(!cfg.strip_idx_attributes);

    for bad in [
        &b"{\"unknown\":true}"[..],
        &b"{\"requireBgzfEof\":true,\"requireBgzfEof\":false}"[..],
        &b"{\"requireBgzfEof\":1}"[..],
        &b"{\"stripIdxAttributes\":\"yes\"}"[..],
        &b"{} extra"[..],
        &b"[]"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert_eq!(err.kind_name(), "invalid_config");
        assert_eq!(err.exit_code(), 2);
        assert!(!err.is_limit());
        assert!(err.record_index().is_none());
    }
}

#[test]
fn error_kinds_for_corrupt_bcf_truncated_io_and_limits() {
    // Empty input
    let err = convert_to_vec(b"", &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Non-BCF plain VCF text
    let err = convert_to_vec(
        b"##fileformat=VCFv4.2\n",
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert!(!err.is_limit());

    // Truncated BGZF
    let err = convert_to_vec(&SAMPLE_BCF[..24], &Config::default(), Limits::default()).unwrap_err();
    assert!(!err.is_limit());

    // Writer I/O error
    let err = convert_reader(
        Cursor::new(SAMPLE_BCF),
        FailingWriter,
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Io(_)));
    assert_eq!(err.kind_name(), "io_error");
    assert_eq!(err.exit_code(), 1);

    // Record count limit
    let err = convert_to_vec(
        SAMPLE_BCF,
        &Config::default(),
        Limits {
            max_records: 1,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Decompressed byte limit
    let err = convert_to_vec(
        SAMPLE_BCF,
        &Config::default(),
        Limits {
            max_decompressed_bytes: 16,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(err.is_limit());

    // Header text byte limit
    let err = convert_to_vec(
        SAMPLE_BCF,
        &Config::default(),
        Limits {
            max_header_text_bytes: 16,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(err.is_limit());
}

#[test]
fn chunk_boundary_invariance_reader_push_stream_and_split_bgzf_blocks() {
    // 1. One-byte Read chunks
    let mut out_1b = Vec::new();
    let stats_1b = convert_reader(
        OneByteReader::new(SAMPLE_BCF),
        &mut out_1b,
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(out_1b, EXPECTED_SAMPLE_VCF);
    assert!(stats_1b.records_converted > 0);

    // 2. Multi-BGZF-block BCF where every 19 uncompressed bytes sit in their own BGZF block
    let split_bcf = rechunk_bcf_via_raw_header_and_records(SAMPLE_BCF, 19);
    let out_split = convert_to_vec(&split_bcf, &Config::default(), Limits::default()).unwrap();
    assert_eq!(out_split, EXPECTED_SAMPLE_VCF);

    // 3. Push stream fed 1 byte at a time over the split-BGZF BCF
    let mut stream = BcfToVcfStream::new(Config::default(), Limits::default());
    let mut out_stream = Vec::new();
    for b in split_bcf.chunks(1) {
        stream.push(b, &mut out_stream).unwrap();
    }
    let has_eof = stream.finish(&mut out_stream).unwrap();
    assert!(has_eof);
    assert_eq!(out_stream, EXPECTED_SAMPLE_VCF);
}

#[test]
fn push_stream_respects_require_bgzf_eof_and_strip_idx_false() {
    let stripped = &SAMPLE_BCF[..SAMPLE_BCF.len() - BGZF_EOF_BLOCK.len()];
    let mut strict = BcfToVcfStream::new(
        Config {
            require_bgzf_eof: true,
            strip_idx_attributes: false,
        },
        Limits::default(),
    );
    let mut out = Vec::new();
    for chunk in stripped.chunks(13) {
        strict.push(chunk, &mut out).unwrap();
    }
    let err = strict.finish(&mut out).unwrap_err();
    assert_eq!(err.kind_name(), "missing_bgzf_eof");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_decode_matches_single_threaded_output() {
    let split_bcf = rechunk_bcf_via_raw_header_and_records(SAMPLE_BCF, 29);
    let t1 = convert_to_vec(
        &split_bcf,
        &Config::default(),
        Limits {
            threads: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    let t2 = convert_to_vec(
        &split_bcf,
        &Config::default(),
        Limits {
            threads: 2,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(t1, EXPECTED_SAMPLE_VCF);
    assert_eq!(t2, EXPECTED_SAMPLE_VCF);
}
