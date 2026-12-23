//! Low-level SAMv1 §4.1 BGZF block framing, inflation, and single-block
//! deterministic compression helpers (ADR-0026).
//!
//! Pure safe Rust (`#![forbid(unsafe_code)]`), reusing solely `flate2`
//! (`miniz_oxide` + `crc32fast`). Used by zero-recompression BGZF splicing
//! (`moonwater-bam-cat`) and virtual-offset BAM indexing (`moonwater-bam-index`).

use std::io::Read;

use flate2::read::DeflateDecoder;
use flate2::{Compress, Compression, Crc};

use crate::error::BamError;
use crate::writer::{compress_bgzf_chunk_into, BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE};

/// Parsed metadata for a single validated SAMv1 §4.1 BGZF block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BgzfBlockMeta {
    /// Total compressed member byte length (`BSIZE + 1`, `<= 65,536`).
    pub total_len: usize,
    /// Byte offset inside the block where the raw DEFLATE stream (`CDATA`) begins.
    pub cdata_start: usize,
    /// Expected CRC32 of the uncompressed payload from the 8-byte trailer.
    pub crc32: u32,
    /// Expected uncompressed byte length (`ISIZE`, `<= 65,536`) from the 8-byte trailer.
    pub isize: u32,
}

/// Result of probing the start of a byte buffer for a BGZF block length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgzfHeaderStatus {
    /// More compressed bytes are needed before `BSIZE` can be determined.
    NeedMore,
    /// Valid BGZF header with known total compressed member length (`<= 65,536`).
    Ready { total_len: usize },
}

/// Probe the leading bytes of a SAMv1 §4.1 BGZF block to determine its exact
/// total compressed length (`BSIZE + 1`).
///
/// Fails closed with [`BamError::InvalidGzip`] on non-gzip bytes, plain RFC 1952
/// gzip lacking the `FEXTRA` flag or `BC` subfield, invalid `BSIZE`, or truncated
/// extra subfields.
pub fn probe_bgzf_block_len(buf: &[u8]) -> Result<BgzfHeaderStatus, BamError> {
    if buf.is_empty() {
        return Ok(BgzfHeaderStatus::NeedMore);
    }
    if buf[0] != 0x1f {
        return Err(BamError::InvalidGzip(
            "expected BGZF/gzip magic byte 0x1f".to_string(),
        ));
    }
    if buf.len() < 2 {
        return Ok(BgzfHeaderStatus::NeedMore);
    }
    if buf[1] != 0x8b {
        return Err(BamError::InvalidGzip(
            "expected BGZF/gzip magic byte 0x8b".to_string(),
        ));
    }
    if buf.len() < 12 {
        return Ok(BgzfHeaderStatus::NeedMore);
    }
    if buf[2] != 0x08 {
        return Err(BamError::InvalidGzip(format!(
            "unsupported gzip compression method {} (expected 8/DEFLATE)",
            buf[2]
        )));
    }
    let flg = buf[3];
    if (flg & 0xe0) != 0 {
        return Err(BamError::InvalidGzip(
            "non-zero reserved RFC 1952 header flag bits in BGZF block".to_string(),
        ));
    }
    if (flg & 0x04) == 0 {
        return Err(BamError::InvalidGzip(
            "non-BGZF gzip stream (missing FEXTRA flag and BC subfield)".to_string(),
        ));
    }
    let xlen = u16::from_le_bytes([buf[10], buf[11]]) as usize;
    let header_end = 12usize
        .checked_add(xlen)
        .ok_or_else(|| BamError::InvalidGzip("BGZF XLEN overflow".to_string()))?;
    if buf.len() < header_end {
        return Ok(BgzfHeaderStatus::NeedMore);
    }

    let extra = &buf[12..header_end];
    let mut ex = 0usize;
    let mut bsize: Option<usize> = None;
    while ex < extra.len() {
        if ex + 4 > extra.len() {
            return Err(BamError::InvalidGzip(
                "truncated BGZF extra subfield header".to_string(),
            ));
        }
        let si1 = extra[ex];
        let si2 = extra[ex + 1];
        let slen = u16::from_le_bytes([extra[ex + 2], extra[ex + 3]]) as usize;
        ex += 4;
        if ex + slen > extra.len() {
            return Err(BamError::InvalidGzip(
                "truncated BGZF extra subfield payload".to_string(),
            ));
        }
        if si1 == b'B' && si2 == b'C' {
            if slen != 2 {
                return Err(BamError::InvalidGzip(format!(
                    "invalid BGZF BC subfield length {slen} (expected 2)"
                )));
            }
            if bsize.is_some() {
                return Err(BamError::InvalidGzip(
                    "duplicate BGZF BC subfield in block header".to_string(),
                ));
            }
            bsize = Some(u16::from_le_bytes([extra[ex], extra[ex + 1]]) as usize + 1);
        }
        ex += slen;
    }

    let total_len = bsize.ok_or_else(|| {
        BamError::InvalidGzip("non-BGZF gzip stream (missing BC subfield)".to_string())
    })?;
    if total_len < header_end + 8 || total_len > BGZF_MAX_BLOCK_SIZE {
        return Err(BamError::InvalidGzip(format!(
            "invalid BGZF block size {total_len}"
        )));
    }

    Ok(BgzfHeaderStatus::Ready { total_len })
}

/// Validate a complete raw BGZF block's framing and extract its [`BgzfBlockMeta`].
pub fn parse_bgzf_block_meta(block: &[u8]) -> Result<BgzfBlockMeta, BamError> {
    let total_len = match probe_bgzf_block_len(block)? {
        BgzfHeaderStatus::Ready { total_len } => total_len,
        BgzfHeaderStatus::NeedMore => {
            return Err(BamError::InvalidGzip(
                "truncated BGZF block header".to_string(),
            ));
        }
    };
    if block.len() != total_len {
        return Err(BamError::InvalidGzip(format!(
            "BGZF block length mismatch (got {} bytes, header declared {total_len})",
            block.len()
        )));
    }
    let flg = block[3];
    let xlen = u16::from_le_bytes([block[10], block[11]]) as usize;
    let mut pos = 12 + xlen;
    let trailer_start = total_len - 8;

    // Optional RFC 1952 FNAME (NUL-terminated).
    if (flg & 0x08) != 0 {
        let Some(rel) = block[pos..trailer_start].iter().position(|&b| b == 0) else {
            return Err(BamError::InvalidGzip(
                "unterminated FNAME in BGZF header".to_string(),
            ));
        };
        pos += rel + 1;
    }
    // Optional RFC 1952 FCOMMENT (NUL-terminated).
    if (flg & 0x10) != 0 {
        let Some(rel) = block[pos..trailer_start].iter().position(|&b| b == 0) else {
            return Err(BamError::InvalidGzip(
                "unterminated FCOMMENT in BGZF header".to_string(),
            ));
        };
        pos += rel + 1;
    }
    // Optional RFC 1952 FHCRC (2-byte header CRC16).
    if (flg & 0x02) != 0 {
        if pos + 2 > trailer_start {
            return Err(BamError::InvalidGzip(
                "truncated FHCRC in BGZF header".to_string(),
            ));
        }
        pos += 2;
    }
    if pos > trailer_start {
        return Err(BamError::InvalidGzip(
            "BGZF header exceeds block payload bounds".to_string(),
        ));
    }

    let trailer = &block[trailer_start..total_len];
    let crc32 = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    if isize as usize > BGZF_MAX_BLOCK_SIZE {
        return Err(BamError::InvalidGzip(format!(
            "BGZF ISIZE ({isize}) exceeds maximum block size {BGZF_MAX_BLOCK_SIZE}"
        )));
    }

    Ok(BgzfBlockMeta {
        total_len,
        cdata_start: pos,
        crc32,
        isize,
    })
}

/// Inflate a single validated BGZF block into `out` (clearing `out` first),
/// strictly verifying the raw DEFLATE stream, exact `ISIZE`, and `CRC32`.
pub fn inflate_bgzf_block(block: &[u8], out: &mut Vec<u8>) -> Result<BgzfBlockMeta, BamError> {
    let meta = parse_bgzf_block_meta(block)?;
    let cdata = &block[meta.cdata_start..meta.total_len - 8];

    out.clear();
    out.reserve(meta.isize as usize);

    let mut inflater = DeflateDecoder::new(cdata);
    let mut tmp = [0u8; 16 * 1024];
    loop {
        let n = inflater
            .read(&mut tmp)
            .map_err(|e| BamError::InvalidGzip(format!("BGZF DEFLATE error: {e}")))?;
        if n == 0 {
            break;
        }
        if out.len() + n > BGZF_MAX_BLOCK_SIZE {
            return Err(BamError::InvalidGzip(format!(
                "inflated BGZF block exceeds {BGZF_MAX_BLOCK_SIZE} bytes"
            )));
        }
        out.extend_from_slice(&tmp[..n]);
    }

    if inflater.total_in() as usize != cdata.len() {
        return Err(BamError::InvalidGzip(
            "trailing bytes after DEFLATE stream inside BGZF block".to_string(),
        ));
    }
    if out.len() != meta.isize as usize {
        return Err(BamError::InvalidGzip(format!(
            "BGZF ISIZE mismatch (inflated {} bytes, trailer declared {})",
            out.len(),
            meta.isize
        )));
    }
    let mut crc = Crc::new();
    crc.update(out);
    if crc.sum() != meta.crc32 {
        return Err(BamError::InvalidGzip(format!(
            "BGZF CRC32 mismatch (computed {:#010x}, trailer declared {:#010x})",
            crc.sum(),
            meta.crc32
        )));
    }

    Ok(meta)
}

/// Compress an arbitrary uncompressed slice into one or more deterministic
/// SAMv1 §4.1 BGZF block(s) (`MTIME=0`, `XFL=0`, `OS=255`, `BSIZE <= 65,535`),
/// appending directly into `out`.
///
/// If `plain` is empty, appends nothing (callers emit `BGZF_EOF_BLOCK` once at
/// stream end).
pub fn compress_bgzf_bytes_into(
    plain: &[u8],
    compression_level: u32,
    out: &mut Vec<u8>,
) -> Result<(), BamError> {
    if plain.is_empty() {
        return Ok(());
    }
    let mut compressor = Compress::new(Compression::new(compression_level), false);
    let mut scratch = Vec::with_capacity(plain.len().min(BGZF_MAX_ISIZE) + 128);
    for chunk in plain.chunks(BGZF_MAX_ISIZE) {
        compress_bgzf_chunk_into(chunk, &mut compressor, &mut scratch, out)
            .map_err(BamError::Io)?;
    }
    Ok(())
}
