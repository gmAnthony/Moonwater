//! Low-level SAMv1 §4.1 BGZF block framing, inflation, and single-block
//! deterministic compression helpers.

use std::io::{self, Read};

use flate2::read::DeflateDecoder;
use flate2::{Compress, Compression, Crc, FlushCompress, Status};

use crate::{BgzfError, BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE};

/// Fixed BGZF header (18 bytes) + trailer (8 bytes) framing overhead per block.
const BGZF_FRAMING_OVERHEAD: usize = 18 + 8;

/// Deterministic 18-byte SAMv1 §4.1 BGZF header template (`MTIME=0`, `XFL=0`, `OS=255`,
/// `BC` subfield). Bytes `16..18` are patched with `BSIZE` (`total_block_len - 1`) after deflation.
const BGZF_HEADER_TEMPLATE: [u8; 18] = [
    0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, b'B', b'C', 0x02, 0x00,
    0x00, 0x00,
];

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

/// Locate the SAMv1 §4.1 `BC` subfield (`SI1='B', SI2='C', SLEN=2`) inside an
/// RFC 1952 `FEXTRA` payload and return its `BSIZE` (`total_block_len - 1`).
pub fn find_bgzf_bsize(extra: &[u8]) -> Option<u16> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let si1 = extra[pos];
        let si2 = extra[pos + 1];
        let slen = u16::from_le_bytes([extra[pos + 2], extra[pos + 3]]) as usize;
        let data_start = pos + 4;
        let data_end = data_start.checked_add(slen)?;
        if data_end > extra.len() {
            return None;
        }
        if si1 == b'B' && si2 == b'C' && slen == 2 {
            return Some(u16::from_le_bytes([
                extra[data_start],
                extra[data_start + 1],
            ]));
        }
        pos = data_end;
    }
    None
}

/// Probe the leading bytes of a SAMv1 §4.1 BGZF block to determine its exact
/// total compressed length (`BSIZE + 1`).
///
/// Fails closed with [`BgzfError::InvalidGzip`] on non-gzip bytes, plain RFC 1952
/// gzip lacking the `FEXTRA` flag or `BC` subfield, invalid `BSIZE`, or truncated
/// extra subfields.
pub fn probe_bgzf_block_len(buf: &[u8]) -> Result<BgzfHeaderStatus, BgzfError> {
    if buf.is_empty() {
        return Ok(BgzfHeaderStatus::NeedMore);
    }
    if buf[0] != 0x1f {
        return Err(BgzfError::InvalidGzip(
            "expected BGZF/gzip magic byte 0x1f".to_string(),
        ));
    }
    if buf.len() < 2 {
        return Ok(BgzfHeaderStatus::NeedMore);
    }
    if buf[1] != 0x8b {
        return Err(BgzfError::InvalidGzip(
            "expected BGZF/gzip magic byte 0x8b".to_string(),
        ));
    }
    if buf.len() < 12 {
        return Ok(BgzfHeaderStatus::NeedMore);
    }
    if buf[2] != 0x08 {
        return Err(BgzfError::InvalidGzip(format!(
            "unsupported gzip compression method {} (expected 8/DEFLATE)",
            buf[2]
        )));
    }
    let flg = buf[3];
    if (flg & 0xe0) != 0 {
        return Err(BgzfError::InvalidGzip(
            "non-zero reserved RFC 1952 header flag bits in BGZF block".to_string(),
        ));
    }
    if (flg & 0x04) == 0 {
        return Err(BgzfError::InvalidGzip(
            "non-BGZF gzip stream (missing FEXTRA flag and BC subfield)".to_string(),
        ));
    }
    let xlen = u16::from_le_bytes([buf[10], buf[11]]) as usize;
    let header_end = 12usize
        .checked_add(xlen)
        .ok_or_else(|| BgzfError::InvalidGzip("BGZF XLEN overflow".to_string()))?;
    if buf.len() < header_end {
        return Ok(BgzfHeaderStatus::NeedMore);
    }

    let extra = &buf[12..header_end];
    let mut ex = 0usize;
    let mut bsize: Option<usize> = None;
    while ex < extra.len() {
        if ex + 4 > extra.len() {
            return Err(BgzfError::InvalidGzip(
                "truncated BGZF extra subfield header".to_string(),
            ));
        }
        let si1 = extra[ex];
        let si2 = extra[ex + 1];
        let slen = u16::from_le_bytes([extra[ex + 2], extra[ex + 3]]) as usize;
        ex += 4;
        if ex + slen > extra.len() {
            return Err(BgzfError::InvalidGzip(
                "truncated BGZF extra subfield payload".to_string(),
            ));
        }
        if si1 == b'B' && si2 == b'C' {
            if slen != 2 {
                return Err(BgzfError::InvalidGzip(format!(
                    "invalid BGZF BC subfield length {slen} (expected 2)"
                )));
            }
            if bsize.is_some() {
                return Err(BgzfError::InvalidGzip(
                    "duplicate BGZF BC subfield in block header".to_string(),
                ));
            }
            bsize = Some(u16::from_le_bytes([extra[ex], extra[ex + 1]]) as usize + 1);
        }
        ex += slen;
    }

    let total_len = bsize.ok_or_else(|| {
        BgzfError::InvalidGzip("non-BGZF gzip stream (missing BC subfield)".to_string())
    })?;
    if total_len < header_end + 8 || total_len > BGZF_MAX_BLOCK_SIZE {
        return Err(BgzfError::InvalidGzip(format!(
            "invalid BGZF block size {total_len}"
        )));
    }

    Ok(BgzfHeaderStatus::Ready { total_len })
}

/// Validate a complete raw BGZF block's framing and extract its [`BgzfBlockMeta`].
pub fn parse_bgzf_block_meta(block: &[u8]) -> Result<BgzfBlockMeta, BgzfError> {
    let total_len = match probe_bgzf_block_len(block)? {
        BgzfHeaderStatus::Ready { total_len } => total_len,
        BgzfHeaderStatus::NeedMore => {
            return Err(BgzfError::InvalidGzip(
                "truncated BGZF block header".to_string(),
            ));
        }
    };
    if block.len() != total_len {
        return Err(BgzfError::InvalidGzip(format!(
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
            return Err(BgzfError::InvalidGzip(
                "unterminated FNAME in BGZF header".to_string(),
            ));
        };
        pos += rel + 1;
    }
    // Optional RFC 1952 FCOMMENT (NUL-terminated).
    if (flg & 0x10) != 0 {
        let Some(rel) = block[pos..trailer_start].iter().position(|&b| b == 0) else {
            return Err(BgzfError::InvalidGzip(
                "unterminated FCOMMENT in BGZF header".to_string(),
            ));
        };
        pos += rel + 1;
    }
    // Optional RFC 1952 FHCRC (2-byte header CRC16).
    if (flg & 0x02) != 0 {
        if pos + 2 > trailer_start {
            return Err(BgzfError::InvalidGzip(
                "truncated FHCRC in BGZF header".to_string(),
            ));
        }
        pos += 2;
    }
    if pos > trailer_start {
        return Err(BgzfError::InvalidGzip(
            "BGZF header exceeds block payload bounds".to_string(),
        ));
    }

    let trailer = &block[trailer_start..total_len];
    let crc32 = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    if isize as usize > BGZF_MAX_BLOCK_SIZE {
        return Err(BgzfError::InvalidGzip(format!(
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
pub fn inflate_bgzf_block(block: &[u8], out: &mut Vec<u8>) -> Result<BgzfBlockMeta, BgzfError> {
    let meta = parse_bgzf_block_meta(block)?;
    let cdata = &block[meta.cdata_start..meta.total_len - 8];

    out.clear();
    out.reserve(meta.isize as usize);

    let mut inflater = DeflateDecoder::new(cdata);
    let mut tmp = [0u8; 16 * 1024];
    loop {
        let n = inflater
            .read(&mut tmp)
            .map_err(|e| BgzfError::InvalidGzip(format!("BGZF DEFLATE error: {e}")))?;
        if n == 0 {
            break;
        }
        if out.len() + n > BGZF_MAX_BLOCK_SIZE {
            return Err(BgzfError::InvalidGzip(format!(
                "inflated BGZF block exceeds {BGZF_MAX_BLOCK_SIZE} bytes"
            )));
        }
        out.extend_from_slice(&tmp[..n]);
    }

    if inflater.total_in() as usize != cdata.len() {
        return Err(BgzfError::InvalidGzip(
            "trailing bytes after DEFLATE stream inside BGZF block".to_string(),
        ));
    }
    if out.len() != meta.isize as usize {
        return Err(BgzfError::InvalidGzip(format!(
            "BGZF ISIZE mismatch (inflated {} bytes, trailer declared {})",
            out.len(),
            meta.isize
        )));
    }
    let mut crc = Crc::new();
    crc.update(out);
    if crc.sum() != meta.crc32 {
        return Err(BgzfError::InvalidGzip(format!(
            "BGZF CRC32 mismatch (computed {:#010x}, trailer declared {:#010x})",
            crc.sum(),
            meta.crc32
        )));
    }

    Ok(meta)
}

/// Deflate `chunk` directly onto the end of `out` using a reusable `flate2::Compress` instance.
fn deflate_append(chunk: &[u8], compressor: &mut Compress, out: &mut Vec<u8>) -> io::Result<()> {
    compressor.reset();
    let initial_extra = chunk.len().saturating_add(128).max(256);
    out.reserve(initial_extra);
    let mut consumed = 0usize;
    loop {
        if out.len() == out.capacity() {
            out.reserve(4096);
        }
        let before_in = compressor.total_in();
        let before_out = compressor.total_out();
        let status = compressor
            .compress_vec(&chunk[consumed..], out, FlushCompress::Finish)
            .map_err(|e| io::Error::other(format!("DEFLATE compression error: {e}")))?;
        let d_in = (compressor.total_in() - before_in) as usize;
        let d_out = (compressor.total_out() - before_out) as usize;
        consumed += d_in;
        match status {
            Status::StreamEnd => return Ok(()),
            Status::Ok | Status::BufError => {
                if d_in == 0 && d_out == 0 {
                    out.reserve(4096);
                }
            }
        }
    }
}

/// Compress a non-empty chunk (`len <= BGZF_MAX_ISIZE`) into one (or recursively halved)
/// SAMv1 §4.1 BGZF block(s), appending exact deterministic bytes directly into `out`,
/// strictly enforcing `block_len <= 65,536` (`BSIZE <= 65,535`), and returning the
/// number of emitted BGZF blocks.
pub fn compress_bgzf_chunk_into(
    chunk: &[u8],
    compressor: &mut Compress,
    out: &mut Vec<u8>,
) -> io::Result<u64> {
    debug_assert!(!chunk.is_empty());
    debug_assert!(chunk.len() <= BGZF_MAX_ISIZE);

    let block_start = out.len();
    out.reserve(
        chunk
            .len()
            .saturating_add(128 + BGZF_FRAMING_OVERHEAD)
            .max(256),
    );
    out.extend_from_slice(&BGZF_HEADER_TEMPLATE);

    let deflate_start = out.len();
    deflate_append(chunk, compressor, out)?;
    let deflated_len = out.len() - deflate_start;

    let total_block_len = BGZF_FRAMING_OVERHEAD + deflated_len;
    if total_block_len > BGZF_MAX_BLOCK_SIZE {
        // Incompressible data expanded past the 65,536-byte BGZF ceiling: rollback and split deterministically.
        out.truncate(block_start);
        debug_assert!(chunk.len() > 1);
        let mid = chunk.len() / 2;
        let left = compress_bgzf_chunk_into(&chunk[..mid], compressor, out)?;
        let right = compress_bgzf_chunk_into(&chunk[mid..], compressor, out)?;
        return Ok(left + right);
    }

    let bsize = (total_block_len - 1) as u16;
    let bsize_le = bsize.to_le_bytes();
    out[block_start + 16] = bsize_le[0];
    out[block_start + 17] = bsize_le[1];

    let mut crc = Crc::new();
    crc.update(chunk);
    let crc32_le = crc.sum().to_le_bytes();
    let isize_le = (chunk.len() as u32).to_le_bytes();

    let trailer: [u8; 8] = [
        crc32_le[0],
        crc32_le[1],
        crc32_le[2],
        crc32_le[3],
        isize_le[0],
        isize_le[1],
        isize_le[2],
        isize_le[3],
    ];
    out.extend_from_slice(&trailer);
    Ok(1)
}

/// Compress an arbitrary uncompressed slice into one or more deterministic
/// SAMv1 §4.1 BGZF block(s) (`MTIME=0`, `XFL=0`, `OS=255`, `BSIZE <= 65,535`),
/// appending directly into `out`.
///
/// If `plain` is empty, appends nothing (callers emit [`crate::BGZF_EOF_BLOCK`] once at
/// stream end).
pub fn compress_bgzf_bytes_into(
    plain: &[u8],
    compression_level: u32,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    if plain.is_empty() {
        return Ok(());
    }
    let mut compressor = Compress::new(Compression::new(compression_level), false);
    for chunk in plain.chunks(BGZF_MAX_ISIZE) {
        let _ = compress_bgzf_chunk_into(chunk, &mut compressor, out)?;
    }
    Ok(())
}
