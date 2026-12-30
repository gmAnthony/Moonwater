//! Moonwater Shared Format Primitive: `moonwater-bgzf`
//! Version: `1.0.0`
//! Contract: SAMv1 §4.1 (BGZF block framing & §4.1.1 virtual offsets), ADR-0031,
//! Constitution Article 10
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter primitive crate reusing ADR-0004
//! `flate2 1.1.11` (`miniz_oxide 0.9.1` + `crc32fast 1.5.6`).
//! Zero new external crates in `Cargo.lock`, zero C dependencies,
//! `#![forbid(unsafe_code)]`, portable across native, `wasm32-unknown-unknown`,
//! and `wasm32-wasip1`.
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

use std::fmt;
use std::io;

mod block;
mod reader;
mod writer;

pub use block::{
    compress_bgzf_bytes_into, compress_bgzf_chunk_into, find_bgzf_bsize, inflate_bgzf_block,
    parse_bgzf_block_meta, probe_bgzf_block_len, BgzfBlockMeta, BgzfHeaderStatus,
};
pub use reader::{probe_leading_bgzf, BgzfStreamDecoder, PrefixedBgzfReader};
pub use writer::{BgzfWriteStats, BgzfWriter};

/// Standard 28-byte SAMv1 §4.1.2 empty BGZF EOF block.
pub const BGZF_EOF_BLOCK: [u8; 28] = [
    0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Maximum uncompressed payload bytes per BGZF block (`0xFF00` = 65,280 bytes),
/// matching `htslib`/`bgzip` block partitioning.
pub const BGZF_MAX_ISIZE: usize = 65_280;

/// Strict SAMv1 §4.1 maximum total byte length of any single BGZF block (`BSIZE + 1 <= 65,536`).
pub const BGZF_MAX_BLOCK_SIZE: usize = 65_536;

/// Default DEFLATE compression level (`6`).
pub const DEFAULT_COMPRESSION_LEVEL: u32 = 6;

/// Maximum valid DEFLATE compression level (`0..=9`).
pub const MAX_COMPRESSION_LEVEL: u32 = 9;

/// BGZF virtual file offset (`coffset << 16 | uoffset`, SAMv1 §4.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VirtualOffset(pub u64);

impl VirtualOffset {
    /// Construct a virtual offset from a 48-bit compressed block file offset and
    /// 16-bit uncompressed in-block byte offset.
    #[inline]
    pub const fn from_parts(coffset: u64, uoffset: u16) -> Self {
        Self((coffset << 16) | (uoffset as u64))
    }

    /// 0-based byte offset of the BGZF block start in the compressed file (`v >> 16`).
    #[inline]
    pub const fn coffset(self) -> u64 {
        self.0 >> 16
    }

    /// 0-based byte offset inside the inflated BGZF block (`v & 0xFFFF`).
    #[inline]
    pub const fn uoffset(self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }

    /// Raw 64-bit packed representation.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Errors returned by SAMv1 §4.1 BGZF framing, inflation, and stream decoding.
#[derive(Debug)]
pub enum BgzfError {
    /// Malformed or truncated gzip/BGZF framing, DEFLATE stream, CRC32, or ISIZE.
    InvalidGzip(String),
    /// Underlying I/O error from the wrapped reader or writer.
    Io(io::Error),
}

impl fmt::Display for BgzfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BgzfError::InvalidGzip(msg) => write!(f, "invalid BGZF/gzip stream: {msg}"),
            BgzfError::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for BgzfError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BgzfError::Io(err) => Some(err),
            BgzfError::InvalidGzip(_) => None,
        }
    }
}

impl From<io::Error> for BgzfError {
    fn from(err: io::Error) -> Self {
        BgzfError::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn virtual_offset_round_trip() {
        let vo = VirtualOffset::from_parts(0x1234_5678_9abc, 0x4321);
        assert_eq!(vo.coffset(), 0x1234_5678_9abc);
        assert_eq!(vo.uoffset(), 0x4321);
        assert_eq!(vo.raw(), (0x1234_5678_9abc_u64 << 16) | 0x4321);
    }

    #[test]
    fn bgzf_writer_and_stream_decoder_round_trip_single_and_parallel() {
        let mut payload = Vec::with_capacity(200_000);
        for i in 0..200_000u32 {
            payload.push(((i.wrapping_mul(31) ^ (i >> 3)) & 0xff) as u8);
        }

        let mut single_buf = Vec::new();
        let (single_buf, single_stats) = {
            let mut w = BgzfWriter::new(&mut single_buf, DEFAULT_COMPRESSION_LEVEL).unwrap();
            w.write_all(&payload).unwrap();
            w.finish_with_stats().unwrap()
        };
        assert_eq!(single_stats.input_bytes, payload.len() as u64);
        assert_eq!(single_stats.output_bytes, single_buf.len() as u64);
        assert!(single_stats.blocks >= 4);
        assert!(single_buf.ends_with(&BGZF_EOF_BLOCK));

        let mut par_buf = Vec::new();
        let (par_buf, par_stats) = {
            let mut w =
                BgzfWriter::with_threads(&mut par_buf, DEFAULT_COMPRESSION_LEVEL, 4).unwrap();
            w.write_all(&payload).unwrap();
            w.finish_with_stats().unwrap()
        };
        assert_eq!(single_buf, par_buf);
        assert_eq!(single_stats, par_stats);

        for threads in [1usize, 4usize] {
            let mut slice = single_buf.as_slice();
            let mut prefix = [0u8; 4];
            std::io::Read::read_exact(&mut slice, &mut prefix).unwrap();
            let mut dec = BgzfStreamDecoder::from_prefix(slice, prefix, threads).unwrap();
            let mut out = Vec::new();
            let mut tmp = [0u8; 4096];
            let max_len = tmp.len();
            loop {
                let n = dec.read_decompressed(&mut tmp, max_len).unwrap();
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&tmp[..n]);
            }
            assert_eq!(out, payload);
            assert!(dec.into_bgzf_eof_present());
        }
    }

    #[test]
    fn single_block_probe_parse_and_inflate_round_trip() {
        let plain = b"hello bgzf world\n".repeat(128);
        let mut compressed = Vec::new();
        compress_bgzf_bytes_into(&plain, 6, &mut compressed).unwrap();
        assert_eq!(
            probe_bgzf_block_len(&compressed).unwrap(),
            BgzfHeaderStatus::Ready {
                total_len: compressed.len()
            }
        );
        let meta = parse_bgzf_block_meta(&compressed).unwrap();
        assert_eq!(meta.total_len, compressed.len());
        assert_eq!(meta.isize as usize, plain.len());
        let mut inflated = Vec::new();
        inflate_bgzf_block(&compressed, &mut inflated).unwrap();
        assert_eq!(inflated, plain);
    }

    #[test]
    fn corrupted_bgzf_bsize_fails_identically_single_and_parallel() {
        let mut buf = Vec::new();
        let mut w = BgzfWriter::new(&mut buf, 6).unwrap();
        w.write_all(&vec![b'A'; 70_000]).unwrap();
        w.finish().unwrap();

        let b0_len = u16::from_le_bytes([buf[16], buf[17]]) as usize + 1;
        buf[b0_len + 16] ^= 0xff; // corrupt block 1 BSIZE

        for threads in [1usize, 4usize] {
            let mut slice = buf.as_slice();
            let mut prefix = [0u8; 4];
            std::io::Read::read_exact(&mut slice, &mut prefix).unwrap();
            let mut dec = BgzfStreamDecoder::from_prefix(slice, prefix, threads).unwrap();
            let mut tmp = [0u8; 4096];
            let max_len = tmp.len();
            let mut saw_err = false;
            loop {
                match dec.read_decompressed(&mut tmp, max_len) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(_) => {
                        saw_err = true;
                        break;
                    }
                }
            }
            assert!(
                saw_err,
                "corrupted BGZF BSIZE must be rejected identically at threads={threads}"
            );
        }

        // Corrupt block 0 BSIZE smaller than header+trailer must also fail closed (not fall back to plain gzip).
        let mut bad0 = buf.clone();
        bad0[16..18].copy_from_slice(&5u16.to_le_bytes());
        for threads in [1usize, 4usize] {
            let mut slice = bad0.as_slice();
            let mut prefix = [0u8; 4];
            std::io::Read::read_exact(&mut slice, &mut prefix).unwrap();
            let mut dec = BgzfStreamDecoder::from_prefix(slice, prefix, threads).unwrap();
            let mut tmp = [0u8; 64];
            let err = dec.read_decompressed(&mut tmp, 64).unwrap_err();
            assert!(
                err.to_string().contains("invalid BGZF BSIZE"),
                "unexpected error for block 0 BSIZE=5 at threads={threads}: {err}"
            );
        }
    }

    #[test]
    fn bgzf_optional_rfc1952_headers_decode_identically_1t_4t_and_1b() {
        use flate2::{Compress, Compression, Crc, FlushCompress};

        let payload = b"chr1\t10\tA\tG\n".repeat(40);
        let mut comp = Compress::new(Compression::default(), false);
        let mut raw_deflate = vec![0u8; payload.len() + 128];
        comp.compress(&payload, &mut raw_deflate, FlushCompress::Finish)
            .unwrap();
        raw_deflate.truncate(comp.total_out() as usize);

        let fname = b"sample.vcf\0";
        let fcomment = b"comment\0";
        let fhcrc = [0x34u8, 0x12u8];
        let xlen: u16 = 6;
        let header_len = 12 + xlen as usize + fname.len() + fcomment.len() + fhcrc.len();
        let total_len = header_len + raw_deflate.len() + 8;
        let bsize = (total_len - 1) as u16;

        let mut block = Vec::with_capacity(total_len + BGZF_EOF_BLOCK.len());
        block.extend_from_slice(&[
            0x1f, 0x8b, 0x08, 0x1e, // FEXTRA | FNAME | FCOMMENT | FHCRC
            0, 0, 0, 0, 0, 255,
        ]);
        block.extend_from_slice(&xlen.to_le_bytes());
        block.extend_from_slice(&[b'B', b'C', 2, 0]);
        block.extend_from_slice(&bsize.to_le_bytes());
        block.extend_from_slice(fname);
        block.extend_from_slice(fcomment);
        block.extend_from_slice(&fhcrc);
        block.extend_from_slice(&raw_deflate);
        let mut crc = Crc::new();
        crc.update(&payload);
        block.extend_from_slice(&crc.sum().to_le_bytes());
        block.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        block.extend_from_slice(&BGZF_EOF_BLOCK);

        // Verify optional-header BGZF decodes identically across 1T, 4T, and 1-byte BufReader.
        for threads in [1usize, 4usize] {
            let mut slice = block.as_slice();
            let mut prefix = [0u8; 4];
            std::io::Read::read_exact(&mut slice, &mut prefix).unwrap();
            let mut dec = BgzfStreamDecoder::from_prefix(slice, prefix, threads).unwrap();
            let mut out = Vec::new();
            let mut tmp = [0u8; 64];
            loop {
                let n = dec.read_decompressed(&mut tmp, 64).unwrap();
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&tmp[..n]);
            }
            assert_eq!(out, payload, "threads={threads}");
            assert!(dec.into_bgzf_eof_present());
        }

        struct OneByteReader<'a>(&'a [u8]);
        impl std::io::Read for OneByteReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0.is_empty() || buf.is_empty() {
                    return Ok(0);
                }
                buf[0] = self.0[0];
                self.0 = &self.0[1..];
                Ok(1)
            }
        }
        let mut r = OneByteReader(&block);
        let mut prefix = [0u8; 4];
        std::io::Read::read_exact(&mut r, &mut prefix).unwrap();
        let mut dec = BgzfStreamDecoder::from_prefix(r, prefix, 1).unwrap();
        let mut out = Vec::new();
        let mut tmp = [0u8; 17];
        loop {
            let n = dec.read_decompressed(&mut tmp, 17).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&tmp[..n]);
        }
        assert_eq!(out, payload);
        assert!(dec.into_bgzf_eof_present());

        // Inject 1 trailing byte after DEFLATE stream inside the BGZF block and bump BSIZE.
        let mut trailing_block = block[..block.len() - BGZF_EOF_BLOCK.len()].to_vec();
        let trailer_at = trailing_block.len() - 8;
        trailing_block.insert(trailer_at, 0xaa);
        let bad_bsize = (trailing_block.len() - 1) as u16;
        trailing_block[16..18].copy_from_slice(&bad_bsize.to_le_bytes());
        trailing_block.extend_from_slice(&BGZF_EOF_BLOCK);

        for threads in [1usize, 4usize] {
            let mut slice = trailing_block.as_slice();
            let mut prefix = [0u8; 4];
            std::io::Read::read_exact(&mut slice, &mut prefix).unwrap();
            let mut dec = BgzfStreamDecoder::from_prefix(slice, prefix, threads).unwrap();
            let mut tmp = [0u8; 64];
            let err = dec.read_decompressed(&mut tmp, 64).unwrap_err();
            assert!(
                err.to_string().contains("trailing bytes"),
                "unexpected error at threads={threads}: {err}"
            );
        }
    }
}
