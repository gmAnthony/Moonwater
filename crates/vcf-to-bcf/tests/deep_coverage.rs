#![forbid(unsafe_code)]

use std::io::{self, Cursor, Read, Write};

use moonwater_bcfio::{decode_record_to_vcf_line, BcfReader, BcfRecordBuf, Limits as BcfLimits};
use moonwater_vcf_to_bcf::{
    convert_reader, convert_to_vec, parse_config, Config, Error, Limits, VcfToBcfStream,
    BGZF_EOF_BLOCK,
};

const SAMPLE_VCF: &[u8] = include_bytes!("../fixtures/sample.vcf");
const EXPECTED_SAMPLE_BCF: &[u8] = include_bytes!("../fixtures/expected-sample.bcf");
const HEADER_ONLY_VCF: &[u8] = include_bytes!("../fixtures/header-only.vcf");
const EXPECTED_HEADER_ONLY_BCF: &[u8] = include_bytes!("../fixtures/expected-header-only.bcf");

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

fn decode_bcf_to_vcf_text(bcf: &[u8]) -> String {
    let mut reader = BcfReader::new(Cursor::new(bcf), BcfLimits::default()).expect("open bcf");
    let mut out = reader.header().to_vcf_header_text(true);
    let mut rec = BcfRecordBuf::default();
    let mut idx = 0u64;
    while reader.next_record(&mut rec).expect("next record") {
        idx += 1;
        decode_record_to_vcf_line(reader.header(), &rec, idx, &mut out).expect("decode");
        out.push('\n');
    }
    assert!(reader.finish(true).expect("bgzf eof"));
    out
}

#[test]
fn header_only_vcf_produces_valid_header_only_bcf() {
    let mut out = Vec::new();
    let stats = convert_reader(
        Cursor::new(HEADER_ONLY_VCF),
        &mut out,
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(stats.records_converted, 0);
    assert_eq!(out, EXPECTED_HEADER_ONLY_BCF);
    assert!(out.ends_with(&BGZF_EOF_BLOCK));
}

#[test]
fn compression_levels_0_1_6_9_produce_identical_decoded_vcf() {
    let expected_text = decode_bcf_to_vcf_text(EXPECTED_SAMPLE_BCF);
    for level in [0u32, 1, 6, 9] {
        let bcf = convert_to_vec(
            SAMPLE_VCF,
            &Config {
                compression_level: level,
            },
            Limits::default(),
        )
        .unwrap();
        assert!(bcf.ends_with(&BGZF_EOF_BLOCK));
        assert_eq!(decode_bcf_to_vcf_text(&bcf), expected_text);
    }
}

#[test]
fn crlf_line_endings_and_missing_trailing_newline_roundtrip() {
    // Strip trailing newline and convert LF -> CRLF
    let crlf: Vec<u8> = SAMPLE_VCF
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(b"\r\n".as_slice());

    let bcf_reader = convert_to_vec(&crlf, &Config::default(), Limits::default()).unwrap();
    assert_eq!(bcf_reader, EXPECTED_SAMPLE_BCF);

    let mut stream = VcfToBcfStream::new(Config::default(), Limits::default()).unwrap();
    let mut bcf_stream = Vec::new();
    for b in crlf.chunks(1) {
        stream.push(b, &mut bcf_stream).unwrap();
    }
    stream.finish(&mut bcf_stream).unwrap();
    assert_eq!(bcf_stream, EXPECTED_SAMPLE_BCF);
}

#[test]
fn parse_config_covers_compression_level_and_rejects_invalid_inputs() {
    assert_eq!(parse_config(b"").unwrap(), Config::default());
    assert_eq!(parse_config(b"{}").unwrap(), Config::default());
    assert_eq!(
        parse_config(br#"{"compressionLevel":0}"#)
            .unwrap()
            .compression_level,
        0
    );
    assert_eq!(
        parse_config(br#"{"compressionLevel":9}"#)
            .unwrap()
            .compression_level,
        9
    );

    for bad in [
        &b"{\"compressionLevel\":10}"[..],
        &b"{\"compressionLevel\":-1}"[..],
        &b"{\"compressionLevel\":\"6\"}"[..],
        &b"{\"compressionLevel\":1,\"compressionLevel\":2}"[..],
        &b"{\"unknown\":1}"[..],
        &b"{} trailing"[..],
        &[0xff, 0xfe],
    ] {
        let err = parse_config(bad).unwrap_err();
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert_eq!(err.kind_name(), "invalid_config");
        assert_eq!(err.exit_code(), 2);
        assert!(!err.is_limit());
    }
}

#[test]
fn error_kinds_compressed_utf8_empty_malformed_and_io() {
    // Empty input
    let err = convert_to_vec(b"", &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Compressed gzip/BGZF input rejected fail-closed
    let err =
        convert_to_vec(EXPECTED_SAMPLE_BCF, &Config::default(), Limits::default()).unwrap_err();
    assert!(matches!(err, Error::CompressedInput { .. }));
    assert_eq!(err.kind_name(), "compressed_input");
    assert_eq!(err.exit_code(), 2);

    // Invalid UTF-8
    let err = convert_to_vec(
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\xff\xfe\n",
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::InvalidUtf8 { .. }));
    assert_eq!(err.kind_name(), "invalid_utf8");
    assert_eq!(err.exit_code(), 2);

    // Invalid compression level in programmatic Config
    let err = convert_to_vec(
        SAMPLE_VCF,
        &Config {
            compression_level: 10,
        },
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "invalid_config");

    // Malformed VCF missing #CHROM header
    let err = convert_to_vec(
        b"##fileformat=VCFv4.2\n",
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Malformed VCF record (too few columns)
    let bad_rec = b"##fileformat=VCFv4.2\n##contig=<ID=chr1,length=1000>\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\n";
    let err = convert_to_vec(bad_rec, &Config::default(), Limits::default()).unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Writer I/O error
    let err = convert_reader(
        Cursor::new(SAMPLE_VCF),
        FailingWriter,
        &Config::default(),
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind_name(), "io_error");
    assert_eq!(err.exit_code(), 1);
}

#[test]
fn execution_limits_line_header_and_record_caps() {
    // max_line_bytes
    let err = convert_to_vec(SAMPLE_VCF, &Config::default(), Limits::new(16, 100)).unwrap_err();
    assert!(matches!(err, Error::LineTooLong { .. }));
    assert_eq!(err.kind_name(), "line_too_long");
    assert!(err.is_limit());

    // max_header_bytes
    let err = convert_to_vec(
        SAMPLE_VCF,
        &Config::default(),
        Limits {
            max_header_bytes: 16,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(err.is_limit());

    // max_records
    let err =
        convert_to_vec(SAMPLE_VCF, &Config::default(), Limits::new(1024 * 1024, 1)).unwrap_err();
    assert!(err.is_limit());
}

#[test]
fn chunk_boundary_invariance_one_byte_reader_and_push_stream() {
    // 1. One-byte Read chunks
    let mut out_1b = Vec::new();
    let stats = convert_reader(
        OneByteReader::new(SAMPLE_VCF),
        &mut out_1b,
        &Config::default(),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(out_1b, EXPECTED_SAMPLE_BCF);
    assert!(stats.records_converted > 0);

    // 2. Push stream fed 1 byte at a time (splits magic check, header lines, and record lines)
    let mut stream = VcfToBcfStream::new(Config::default(), Limits::default()).unwrap();
    let mut out_stream = Vec::new();
    for b in SAMPLE_VCF.chunks(1) {
        stream.push(b, &mut out_stream).unwrap();
    }
    stream.finish(&mut out_stream).unwrap();
    assert_eq!(out_stream, EXPECTED_SAMPLE_BCF);

    // 3. Push stream detects compressed input even when pushed 1 byte at a time
    let mut gz_stream = VcfToBcfStream::new(Config::default(), Limits::default()).unwrap();
    let mut dummy = Vec::new();
    let mut saw_compressed = false;
    for b in EXPECTED_SAMPLE_BCF.chunks(1) {
        if let Err(Error::CompressedInput { .. }) = gz_stream.push(b, &mut dummy) {
            saw_compressed = true;
            break;
        }
    }
    assert!(saw_compressed);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_bgzf_deflate_matches_single_threaded() {
    let t1 = convert_to_vec(
        SAMPLE_VCF,
        &Config::default(),
        Limits::default().with_threads(1),
    )
    .unwrap();
    let t2 = convert_to_vec(
        SAMPLE_VCF,
        &Config::default(),
        Limits::default().with_threads(2),
    )
    .unwrap();
    assert_eq!(t1, EXPECTED_SAMPLE_BCF);
    assert_eq!(t2, EXPECTED_SAMPLE_BCF);
}
