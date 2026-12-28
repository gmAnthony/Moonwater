//! Thin [`BamError`]-typed wrappers over [`moonwater_bgzf`] low-level SAMv1 §4.1
//! BGZF block framing, inflation, and single-block deterministic compression helpers.

use crate::error::BamError;

pub use moonwater_bgzf::{BgzfBlockMeta, BgzfHeaderStatus};

#[inline]
fn map_bgzf_err(err: moonwater_bgzf::BgzfError) -> BamError {
    match err {
        moonwater_bgzf::BgzfError::InvalidGzip(msg) => BamError::InvalidGzip(msg),
        moonwater_bgzf::BgzfError::Io(io_err) => BamError::Io(io_err),
    }
}

/// Probe the leading bytes of a SAMv1 §4.1 BGZF block to determine its exact
/// total compressed length (`BSIZE + 1`).
pub fn probe_bgzf_block_len(buf: &[u8]) -> Result<BgzfHeaderStatus, BamError> {
    moonwater_bgzf::probe_bgzf_block_len(buf).map_err(map_bgzf_err)
}

/// Validate a complete raw BGZF block's framing and extract its [`BgzfBlockMeta`].
pub fn parse_bgzf_block_meta(block: &[u8]) -> Result<BgzfBlockMeta, BamError> {
    moonwater_bgzf::parse_bgzf_block_meta(block).map_err(map_bgzf_err)
}

/// Inflate a single validated BGZF block into `out` (clearing `out` first),
/// strictly verifying the raw DEFLATE stream, exact `ISIZE`, and `CRC32`.
pub fn inflate_bgzf_block(block: &[u8], out: &mut Vec<u8>) -> Result<BgzfBlockMeta, BamError> {
    moonwater_bgzf::inflate_bgzf_block(block, out).map_err(map_bgzf_err)
}

/// Compress an arbitrary uncompressed slice into one or more deterministic
/// SAMv1 §4.1 BGZF block(s) (`MTIME=0`, `XFL=0`, `OS=255`, `BSIZE <= 65,535`),
/// appending directly into `out`.
pub fn compress_bgzf_bytes_into(
    plain: &[u8],
    compression_level: u32,
    out: &mut Vec<u8>,
) -> Result<(), BamError> {
    moonwater_bgzf::compress_bgzf_bytes_into(plain, compression_level, out).map_err(BamError::Io)
}
