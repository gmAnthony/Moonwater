//! Conformance, framing invariant, and determinism tests for `moonwater-bgzf-compress`.

use std::io::{self, BufReader, Read};

use flate2::read::{DeflateDecoder, MultiGzDecoder};
use flate2::Crc;
use moonwater_bgzf_compress::{
    compress, compress_to_vec, parse_config, Config, Error, Format, BGZF_EOF_BLOCK,
    BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE, EMPTY_GZIP_MEMBER,
};

const SAMPLE_FA: &[u8] = include_bytes!("../fixtures/sample.fa");
const SAMPLE_BED: &[u8] = include_bytes!("../fixtures/sample.bed");
const EMPTY_TXT: &[u8] = include_bytes!("../fixtures/empty.txt");
const EXPECTED_SAMPLE_FA_BGZ: &[u8] = include_bytes!("../fixtures/expected-sample-fa.bgz");
const EXPECTED_SAMPLE_BED_GZ: &[u8] = include_bytes!("../fixtures/expected-sample-bed.gz");
const EXPECTED_EMPTY_BGZ: &[u8] = include_bytes!("../fixtures/expected-empty.bgz");

#[derive(Debug)]
struct ParsedBgzfBlock {
    block_len: usize,
    bsize: u16,
    isize: u32,
    crc32: u32,
    uncompressed: Vec<u8>,
}

/// Independently parse every SAMv1 §4.1 BGZF block, asserting exact deterministic
/// header fields, `BSIZE + 1 == block_len <= 65,536`, per-block CRC32/ISIZE,
/// and exact trailing 28-byte EOF marker.
fn parse_and_verify_bgzf(bytes: &[u8]) -> (Vec<ParsedBgzfBlock>, Vec<u8>) {
    assert!(
        bytes.len() >= BGZF_EOF_BLOCK.len(),
        "BGZF stream shorter than 28-byte EOF block ({} B)",
        bytes.len()
    );
    assert!(
        bytes.ends_with(&BGZF_EOF_BLOCK),
        "BGZF stream must end with canonical 28-byte SAMv1 §4.1.2 EOF block"
    );

    let mut offset = 0usize;
    let mut blocks = Vec::new();
    let mut recovered = Vec::new();

    while offset < bytes.len() {
        assert!(
            offset + 18 <= bytes.len(),
            "truncated BGZF header at offset {offset}"
        );
        let hdr = &bytes[offset..offset + 18];
        assert_eq!(hdr[0], 0x1f, "ID1");
        assert_eq!(hdr[1], 0x8b, "ID2");
        assert_eq!(hdr[2], 0x08, "CM");
        assert_eq!(hdr[3], 0x04, "FLG must be FEXTRA (0x04) only");
        assert_eq!(&hdr[4..8], &[0, 0, 0, 0], "MTIME must be 0");
        assert_eq!(hdr[8], 0x00, "XFL must be 0");
        assert_eq!(hdr[9], 0xff, "OS must be 255 (unknown)");
        assert_eq!(&hdr[10..12], &[6, 0], "XLEN must be 6");
        assert_eq!(hdr[12], b'B', "SI1 must be 'B'");
        assert_eq!(hdr[13], b'C', "SI2 must be 'C'");
        assert_eq!(&hdr[14..16], &[2, 0], "SLEN must be 2");

        let bsize = u16::from_le_bytes([hdr[16], hdr[17]]);
        let block_len = usize::from(bsize) + 1;
        assert!(
            block_len <= BGZF_MAX_BLOCK_SIZE,
            "BGZF block_len {block_len} exceeds SAMv1 §4.1 limit 65536"
        );
        assert!(
            block_len >= 26,
            "BGZF block_len {block_len} smaller than framing overhead"
        );
        assert!(
            offset + block_len <= bytes.len(),
            "BGZF block extends past stream end at offset {offset}"
        );

        let cdata = &bytes[offset + 18..offset + block_len - 8];
        let trailer = &bytes[offset + block_len - 8..offset + block_len];
        let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let expected_isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);

        let mut dec = DeflateDecoder::new(cdata);
        let mut plain = Vec::new();
        dec.read_to_end(&mut plain)
            .expect("valid raw DEFLATE payload inside BGZF block");

        assert_eq!(plain.len() as u32, expected_isize, "BGZF block ISIZE");
        let mut crc = Crc::new();
        crc.update(&plain);
        assert_eq!(crc.sum(), expected_crc, "BGZF block CRC32");

        recovered.extend_from_slice(&plain);
        blocks.push(ParsedBgzfBlock {
            block_len,
            bsize,
            isize: expected_isize,
            crc32: expected_crc,
            uncompressed: plain,
        });
        offset += block_len;
    }

    // Last block must be the empty EOF marker.
    let last = blocks.last().expect("at least EOF block");
    assert_eq!(last.block_len, 28);
    assert_eq!(last.bsize, 27);
    assert_eq!(last.isize, 0);
    assert_eq!(last.crc32, 0);
    assert!(last.uncompressed.is_empty());

    // Also verify MultiGzDecoder agrees byte-for-byte.
    let mut mgz = MultiGzDecoder::new(bytes);
    let mut mgz_out = Vec::new();
    mgz.read_to_end(&mut mgz_out).expect("MultiGzDecoder");
    assert_eq!(mgz_out, recovered);

    (blocks, recovered)
}

/// Independently verify deterministic single-member RFC 1952 gzip framing.
fn verify_deterministic_gzip(bytes: &[u8], expected_plain: &[u8]) {
    assert!(bytes.len() >= 20, "gzip member too short");
    assert_eq!(
        &bytes[..10],
        &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff],
        "deterministic RFC 1952 header mismatch"
    );

    let cdata = &bytes[10..bytes.len() - 8];
    let trailer = &bytes[bytes.len() - 8..];
    let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let expected_isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);

    let mut dec = DeflateDecoder::new(cdata);
    let mut plain = Vec::new();
    dec.read_to_end(&mut plain)
        .expect("valid raw DEFLATE payload inside gzip member");
    assert_eq!(plain, expected_plain);

    let mut crc = Crc::new();
    crc.update(&plain);
    assert_eq!(crc.sum(), expected_crc);
    assert_eq!(expected_isize, expected_plain.len() as u32);

    let mut mgz = MultiGzDecoder::new(bytes);
    let mut mgz_out = Vec::new();
    mgz.read_to_end(&mut mgz_out).expect("MultiGzDecoder");
    assert_eq!(mgz_out, expected_plain);
}

/// Deterministic SplitMix64 pseudo-random byte generator (high-entropy incompressible input).
fn splitmix64_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let bytes = z.to_le_bytes();
        let take = (len - out.len()).min(8);
        out.extend_from_slice(&bytes[..take]);
    }
    out
}

#[test]
fn empty_input_emits_canonical_eof_and_empty_gzip_across_all_levels() {
    assert!(EMPTY_TXT.is_empty());
    for level in 0..=9 {
        let (bgzf, stats) = compress_to_vec(
            EMPTY_TXT,
            &Config {
                format: Format::Bgzf,
                compression_level: level,
            },
        )
        .unwrap();
        assert_eq!(bgzf, BGZF_EOF_BLOCK, "empty bgzf level {level}");
        assert_eq!(stats.input_bytes, 0);
        assert_eq!(stats.output_bytes, 28);
        assert_eq!(stats.blocks, 1);
        let (blocks, plain) = parse_and_verify_bgzf(&bgzf);
        assert_eq!(blocks.len(), 1);
        assert!(plain.is_empty());

        let (gz, gz_stats) = compress_to_vec(
            EMPTY_TXT,
            &Config {
                format: Format::Gzip,
                compression_level: level,
            },
        )
        .unwrap();
        assert_eq!(gz, EMPTY_GZIP_MEMBER, "empty gzip level {level}");
        assert_eq!(gz_stats.input_bytes, 0);
        assert_eq!(gz_stats.output_bytes, 20);
        assert_eq!(gz_stats.blocks, 1);
        verify_deterministic_gzip(&gz, b"");
    }
}

#[test]
fn compresses_fixtures_across_all_levels_for_bgzf_and_gzip() {
    for (name, payload) in [("sample.fa", SAMPLE_FA), ("sample.bed", SAMPLE_BED)] {
        for level in 0..=9 {
            let (bgzf, stats) = compress_to_vec(
                payload,
                &Config {
                    format: Format::Bgzf,
                    compression_level: level,
                },
            )
            .unwrap();
            assert_eq!(stats.input_bytes, payload.len() as u64);
            assert_eq!(stats.output_bytes, bgzf.len() as u64);
            assert_eq!(stats.blocks, 2, "{name} bgzf level {level}");
            let (blocks, recovered) = parse_and_verify_bgzf(&bgzf);
            assert_eq!(blocks.len(), 2);
            assert_eq!(recovered, payload);

            // Exact canonical JSON stats check.
            assert_eq!(
                String::from_utf8(stats.to_canonical_json()).unwrap(),
                format!(
                    "{{\"blocks\":{},\"inputBytes\":{},\"outputBytes\":{}}}",
                    stats.blocks, stats.input_bytes, stats.output_bytes
                )
            );

            let (gz, gz_stats) = compress_to_vec(
                payload,
                &Config {
                    format: Format::Gzip,
                    compression_level: level,
                },
            )
            .unwrap();
            assert_eq!(gz_stats.input_bytes, payload.len() as u64);
            assert_eq!(gz_stats.output_bytes, gz.len() as u64);
            assert_eq!(gz_stats.blocks, 1, "{name} gzip level {level}");
            verify_deterministic_gzip(&gz, payload);
        }
    }
}

#[test]
fn multi_block_bgzf_boundaries_and_sizes() {
    // Boundary sizes around BGZF_MAX_ISIZE (65,280):
    // 65,279 -> 1 data block + 1 EOF = 2 blocks
    // 65,280 -> 1 data block + 1 EOF = 2 blocks
    // 65,281 -> 2 data blocks (65,280 + 1) + 1 EOF = 3 blocks
    // 150,000 -> 3 data blocks (65,280 + 65,280 + 19,440) + 1 EOF = 4 blocks
    let pattern = b">read_0001\nACGTACGTNNTTGGCCAA\n+\nIIIIIIIIIIIIIIIIII\n";
    let make_payload = |n: usize| -> Vec<u8> { pattern.iter().copied().cycle().take(n).collect() };

    for (len, expected_data_blocks) in [
        (BGZF_MAX_ISIZE - 1, 1usize),
        (BGZF_MAX_ISIZE, 1),
        (BGZF_MAX_ISIZE + 1, 2),
        (150_000, 3),
    ] {
        let payload = make_payload(len);
        let (bgzf, stats) = compress_to_vec(&payload, &Config::default()).unwrap();
        assert_eq!(stats.input_bytes, len as u64);
        assert_eq!(stats.output_bytes, bgzf.len() as u64);
        assert_eq!(stats.blocks, (expected_data_blocks + 1) as u64);

        let (blocks, recovered) = parse_and_verify_bgzf(&bgzf);
        assert_eq!(blocks.len(), expected_data_blocks + 1);
        assert_eq!(recovered, payload);
        for (idx, b) in blocks[..expected_data_blocks].iter().enumerate() {
            let expected_chunk_len = if idx + 1 < expected_data_blocks {
                BGZF_MAX_ISIZE
            } else {
                len - idx * BGZF_MAX_ISIZE
            };
            assert_eq!(b.isize as usize, expected_chunk_len);
        }
    }
}

#[test]
fn high_entropy_incompressible_data_obeys_65536_bgzf_block_ceiling() {
    let payload = splitmix64_bytes(0x5eed_cafe_1234_5678, 200_000);
    for level in [0, 1, 6, 9] {
        let (bgzf, stats) = compress_to_vec(
            &payload,
            &Config {
                format: Format::Bgzf,
                compression_level: level,
            },
        )
        .unwrap();
        assert_eq!(stats.input_bytes, payload.len() as u64);
        assert_eq!(stats.output_bytes, bgzf.len() as u64);

        let (blocks, recovered) = parse_and_verify_bgzf(&bgzf);
        assert_eq!(blocks.len() as u64, stats.blocks);
        assert_eq!(recovered, payload);
        for block in &blocks {
            assert!(
                block.block_len <= BGZF_MAX_BLOCK_SIZE,
                "level {level} produced block_len {} > 65536",
                block.block_len
            );
        }

        let (gz, gz_stats) = compress_to_vec(
            &payload,
            &Config {
                format: Format::Gzip,
                compression_level: level,
            },
        )
        .unwrap();
        assert_eq!(gz_stats.input_bytes, payload.len() as u64);
        assert_eq!(gz_stats.output_bytes, gz.len() as u64);
        verify_deterministic_gzip(&gz, &payload);
    }
}

#[test]
fn chunk_invariance_with_one_byte_reader_for_bgzf_and_gzip() {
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

    // Exercise >1 BGZF block (70,000 B) so block boundaries are tested under 1-byte reads.
    let payload = splitmix64_bytes(42, 70_000);
    for format in [Format::Bgzf, Format::Gzip] {
        let cfg = Config {
            format,
            compression_level: 6,
        };
        let (direct, direct_stats) = compress_to_vec(&payload, &cfg).unwrap();

        let mut streamed = Vec::new();
        let streamed_stats = compress(
            BufReader::with_capacity(1, OneByteReader(&payload)),
            &mut streamed,
            &cfg,
        )
        .unwrap();

        assert_eq!(
            streamed, direct,
            "1-byte streamed output must match direct output bit-for-bit ({format:?})"
        );
        assert_eq!(streamed_stats, direct_stats);
    }
}

#[test]
fn config_parser_handles_defaults_valid_values_and_rejects_invalid() {
    assert_eq!(parse_config(b"{}").unwrap(), Config::default());
    assert_eq!(parse_config(b" { \n\t } ").unwrap(), Config::default());
    assert_eq!(
        parse_config(br#"{"format":"gzip"}"#).unwrap(),
        Config {
            format: Format::Gzip,
            compression_level: 6,
        }
    );
    assert_eq!(
        parse_config(br#"{"compressionLevel":0}"#).unwrap(),
        Config {
            format: Format::Bgzf,
            compression_level: 0,
        }
    );
    assert_eq!(
        parse_config(br#"{"compressionLevel":9,"format":"bgzf"}"#).unwrap(),
        Config {
            format: Format::Bgzf,
            compression_level: 9,
        }
    );

    for bad in [
        &b""[..],
        &b"[]"[..],
        &b"{\"unknown\":1}"[..],
        &b"{\"format\":\"zstd\"}"[..],
        &b"{\"format\":\"BGZF\"}"[..],
        &b"{\"format\":123}"[..],
        &b"{\"compressionLevel\":-1}"[..],
        &b"{\"compressionLevel\":10}"[..],
        &b"{\"compressionLevel\":6.0}"[..],
        &b"{\"compressionLevel\":1e1}"[..],
        &b"{\"compressionLevel\":06}"[..],
        &b"{\"compressionLevel\":\"6\"}"[..],
        &b"{\"compressionLevel\":true}"[..],
        &b"{\"format\":\"bgzf\",\"format\":\"gzip\"}"[..],
        &b"{\"compressionLevel\":6,\"compressionLevel\":6}"[..],
        &b"{} trailing"[..],
        &[0xff, 0xfe][..],
    ] {
        let err = parse_config(bad).expect_err(&format!(
            "config {:?} must fail",
            String::from_utf8_lossy(bad)
        ));
        assert!(matches!(err, Error::InvalidConfig(_)));
        assert_eq!(err.exit_code(), 3);
        assert_eq!(err.kind_name(), "invalid_config");
    }

    // Programmatic invalid Config is also rejected by compress().
    let bad_cfg = Config {
        format: Format::Bgzf,
        compression_level: 10,
    };
    let err = compress_to_vec(b"ACGT", &bad_cfg).unwrap_err();
    assert!(matches!(err, Error::InvalidConfig(_)));
    assert_eq!(err.exit_code(), 3);
}

#[test]
fn propagates_underlying_io_errors_with_exit_code_1() {
    struct FailingReader;
    impl Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated reader failure",
            ))
        }
    }

    let mut out = Vec::new();
    let err = compress(FailingReader, &mut out, &Config::default()).unwrap_err();
    assert!(matches!(err, Error::Io(_)));
    assert_eq!(err.exit_code(), 1);
    assert_eq!(err.kind_name(), "io_error");
}

#[test]
fn matches_golden_fixtures_bit_for_bit() {
    let (fa_bgz, _) = compress_to_vec(SAMPLE_FA, &Config::default()).unwrap();
    assert_eq!(fa_bgz, EXPECTED_SAMPLE_FA_BGZ);

    let (bed_gz, _) = compress_to_vec(
        SAMPLE_BED,
        &Config {
            format: Format::Gzip,
            compression_level: 6,
        },
    )
    .unwrap();
    assert_eq!(bed_gz, EXPECTED_SAMPLE_BED_GZ);

    let (empty_bgz, _) = compress_to_vec(EMPTY_TXT, &Config::default()).unwrap();
    assert_eq!(empty_bgz, EXPECTED_EMPTY_BGZ);
}

#[test]
fn parallel_bgzf_compression_matches_single_thread_bit_for_bit() {
    use moonwater_bgzf_compress::{compress_with_limits, Limits};
    use std::io::Write;

    // 1. Mix compressible FASTQ-like blocks + high-entropy incompressible blocks (> 9 BGZF blocks).
    let mut state: u64 = 0xDEAD_BEEF_CAFE_0123;
    let mut payload = Vec::with_capacity(BGZF_MAX_ISIZE * 9 + 4321);
    for blk in 0..9 {
        if blk % 2 == 0 {
            let pat = b"@r1\nACGTACGTNNTTGGCCAA\n+\nIIIIIIIIIIIIIIIIII\n";
            while payload.len() < (blk + 1) * BGZF_MAX_ISIZE {
                payload.extend_from_slice(pat);
            }
            payload.truncate((blk + 1) * BGZF_MAX_ISIZE);
        } else {
            for _ in 0..BGZF_MAX_ISIZE {
                state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut z = state;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                payload.push((z ^ (z >> 31)) as u8);
            }
        }
    }
    payload.extend_from_slice(&[b'A'; 4321]);

    for level in [0u32, 1, 6, 9] {
        let cfg = Config {
            format: Format::Bgzf,
            compression_level: level,
        };
        let mut baseline = Vec::new();
        let stats_1t =
            compress_with_limits(payload.as_slice(), &mut baseline, &cfg, &Limits::new(1)).unwrap();

        for threads in [2usize, 4, 8] {
            let mut out = Vec::new();
            let stats_nt =
                compress_with_limits(payload.as_slice(), &mut out, &cfg, &Limits::new(threads))
                    .unwrap();
            assert_eq!(
                out, baseline,
                "BGZF level={level} 1T != {threads}T byte mismatch"
            );
            assert_eq!(
                stats_nt, stats_1t,
                "BGZF level={level} 1T != {threads}T stats mismatch"
            );
        }
    }

    // 2. Empty input + gzip mode parity under threads=4.
    let mut empty_4t = Vec::new();
    let empty_stats =
        compress_with_limits(&b""[..], &mut empty_4t, &Config::default(), &Limits::new(4)).unwrap();
    assert_eq!(empty_4t, BGZF_EOF_BLOCK);
    assert_eq!(empty_stats.blocks, 1);

    let gz_cfg = Config {
        format: Format::Gzip,
        compression_level: 6,
    };
    let mut gz_1t = Vec::new();
    let mut gz_4t = Vec::new();
    compress_with_limits(SAMPLE_BED, &mut gz_1t, &gz_cfg, &Limits::new(1)).unwrap();
    compress_with_limits(SAMPLE_BED, &mut gz_4t, &gz_cfg, &Limits::new(4)).unwrap();
    assert_eq!(gz_1t, gz_4t);

    // 3. threads == 0 fails with exit code 3 (invalid_config).
    let mut dummy = Vec::new();
    let err = compress_with_limits(SAMPLE_FA, &mut dummy, &Config::default(), &Limits::new(0))
        .unwrap_err();
    assert!(matches!(err, Error::InvalidConfig(_)));
    assert_eq!(err.exit_code(), 3);

    // 4. Downstream BrokenPipe cleanly shuts down worker pool without deadlock.
    struct FailAfterFirstWrite {
        writes: usize,
    }
    impl Write for FailAfterFirstWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            if self.writes > 1 {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let err = compress_with_limits(
        payload.as_slice(),
        FailAfterFirstWrite { writes: 0 },
        &Config::default(),
        &Limits::new(4),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Io(_)));
}
