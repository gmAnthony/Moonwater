//! Streaming BGZF/gzip GA4GH BCFv2.2 binary reader with rolling 28-byte BGZF EOF
//! verification, incremental decompression-bomb limits, and optional deterministic
//! multi-threaded BGZF block inflation (`Limits::threads` on native).

use std::io::{self, Read};

use moonwater_bgzf::{BgzfError, BgzfStreamDecoder};

use crate::codec::BcfRecordBuf;
use crate::error::BcfError;
use crate::header::BcfHeader;
use crate::{Limits, BCF_MAGIC_V2_1, BCF_MAGIC_V2_2};

const RECORD_GROW_CHUNK_BYTES: usize = 64 * 1024;

/// Streaming GA4GH BCFv2.2 reader over any [`Read`] source.
pub struct BcfReader<R: Read> {
    decoder: BgzfStreamDecoder<R>,
    header: BcfHeader,
    limits: Limits,
    decompressed_bytes: u64,
    records_read: u64,
    finished_stream: bool,
}

impl<R: Read> BcfReader<R> {
    /// Open a BGZF/gzip-compressed BCFv2.2 stream and parse its header and dictionaries.
    pub fn new(mut inner: R, limits: Limits) -> Result<Self, BcfError> {
        // Peek up to 4 leading bytes to validate gzip magic (1f 8b) and probe BGZF framing.
        let mut prefix = Vec::with_capacity(4);
        let mut tmp = [0u8; 4];
        while prefix.len() < 4 {
            match inner.read(&mut tmp[..4 - prefix.len()]) {
                Ok(0) => break,
                Ok(n) => prefix.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(BcfError::Io(e)),
            }
        }
        if prefix.len() < 2 || prefix[0] != 0x1f || prefix[1] != 0x8b {
            return Err(BcfError::NotGzip {
                found_prefix: prefix,
            });
        }

        let decoder = if prefix.len() == 4 {
            let p = [prefix[0], prefix[1], prefix[2], prefix[3]];
            BgzfStreamDecoder::from_prefix(inner, p, limits.threads.max(1)).map_err(BcfError::Io)?
        } else {
            BgzfStreamDecoder::single_from_prefix_vec(inner, prefix)
        };

        let mut reader = Self {
            decoder,
            header: BcfHeader::parse(
                "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
            )
            .expect("static placeholder header"),
            limits,
            decompressed_bytes: 0,
            records_read: 0,
            finished_stream: false,
        };

        // 1. Read 5-byte magic (`BCF\x02\x02` or `BCF\x02\x01`)
        let mut magic = [0u8; 5];
        reader.read_exact_checked(&mut magic, "BCF magic")?;
        if magic != BCF_MAGIC_V2_2 && magic != BCF_MAGIC_V2_1 {
            return Err(BcfError::InvalidMagic {
                found: magic.to_vec(),
            });
        }

        // 2. Read l_text (u32 LE) + header text bytes
        let mut l_text_bytes = [0u8; 4];
        reader.read_exact_checked(&mut l_text_bytes, "header length (l_text)")?;
        let l_text = u32::from_le_bytes(l_text_bytes) as usize;
        if l_text > limits.max_header_text_bytes {
            return Err(BcfError::LimitExceeded {
                detail: format!(
                    "BCF header length {l_text} exceeds max_header_text_bytes ({})",
                    limits.max_header_text_bytes
                ),
            });
        }
        let mut header_bytes = Vec::new();
        reader.read_vec_checked(&mut header_bytes, l_text, "BCF header text")?;
        let header_str =
            std::str::from_utf8(&header_bytes).map_err(|e| BcfError::InvalidHeader {
                detail: format!("BCF header text is not valid UTF-8: {e}"),
            })?;
        reader.header = BcfHeader::parse(header_str)?;

        Ok(reader)
    }

    /// Borrow the parsed BCF header and IDX dictionaries.
    pub fn header(&self) -> &BcfHeader {
        &self.header
    }

    /// Read the next binary BCF record into `rec`. Returns `Ok(false)` at clean EOF.
    pub fn next_record(&mut self, rec: &mut BcfRecordBuf) -> Result<bool, BcfError> {
        rec.clear();
        if self.finished_stream {
            return Ok(false);
        }

        let mut sizes = [0u8; 8];
        let mut filled = 0usize;
        while filled < 8 {
            let n = self.read_raw(&mut sizes[filled..])?;
            if n == 0 {
                if filled == 0 {
                    self.finished_stream = true;
                    return Ok(false);
                }
                return Err(BcfError::TruncatedInput {
                    context: "record size prefix (l_shared / l_indiv)",
                });
            }
            filled += n;
        }

        self.records_read += 1;
        if self.records_read > self.limits.max_records {
            return Err(BcfError::LimitExceeded {
                detail: format!(
                    "BCF record count exceeded max_records ({})",
                    self.limits.max_records
                ),
            });
        }

        let l_shared = u32::from_le_bytes([sizes[0], sizes[1], sizes[2], sizes[3]]) as usize;
        let l_indiv = u32::from_le_bytes([sizes[4], sizes[5], sizes[6], sizes[7]]) as usize;
        let total = l_shared
            .checked_add(l_indiv)
            .ok_or_else(|| BcfError::LimitExceeded {
                detail: "BCF record size overflow".to_string(),
            })?;
        if total > self.limits.max_record_bytes {
            return Err(BcfError::LimitExceeded {
                detail: format!(
                    "BCF record #{} size ({total} bytes) exceeds max_record_bytes ({})",
                    self.records_read, self.limits.max_record_bytes
                ),
            });
        }
        if l_shared < 24 {
            return Err(BcfError::InvalidRecord {
                record_index: self.records_read,
                detail: format!("l_shared ({l_shared}) is smaller than mandatory 24-byte header"),
            });
        }

        self.read_vec_checked(&mut rec.shared, l_shared, "record shared section")?;
        self.read_vec_checked(&mut rec.indiv, l_indiv, "record individual section")?;
        Ok(true)
    }

    /// Number of variant records read so far.
    pub fn records_read(&self) -> u64 {
        self.records_read
    }

    /// Verify trailing stream integrity and optional SAMv1 §4.1.2 BGZF EOF block.
    /// Returns `Ok(has_bgzf_eof)`.
    pub fn finish(mut self, require_bgzf_eof: bool) -> Result<bool, BcfError> {
        let mut drain = [0u8; 64];
        while self.read_raw(&mut drain)? > 0 {}
        let has_eof = self.decoder.into_bgzf_eof_present();
        if require_bgzf_eof && !has_eof {
            return Err(BcfError::MissingBgzfEof);
        }
        Ok(has_eof)
    }

    fn read_raw(&mut self, buf: &mut [u8]) -> Result<usize, BcfError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let max_refill = self
            .limits
            .max_decompressed_bytes
            .saturating_sub(self.decompressed_bytes)
            .saturating_add(1)
            .min(usize::MAX as u64) as usize;
        let n = self
            .decoder
            .read_decompressed(buf, max_refill)
            .map_err(|err| match err {
                BgzfError::Io(io_err) => BcfError::Io(io_err),
                BgzfError::InvalidGzip(detail) => BcfError::CorruptGzip { detail },
            })?;
        self.decompressed_bytes = self.decompressed_bytes.saturating_add(n as u64);
        if self.decompressed_bytes > self.limits.max_decompressed_bytes {
            return Err(BcfError::DecompressedTooLarge {
                limit: self.limits.max_decompressed_bytes,
            });
        }
        Ok(n)
    }

    fn read_exact_checked(
        &mut self,
        mut buf: &mut [u8],
        context: &'static str,
    ) -> Result<(), BcfError> {
        while !buf.is_empty() {
            let n = self.read_raw(buf)?;
            if n == 0 {
                return Err(BcfError::TruncatedInput { context });
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    fn read_vec_checked(
        &mut self,
        dst: &mut Vec<u8>,
        len: usize,
        context: &'static str,
    ) -> Result<(), BcfError> {
        dst.clear();
        if len == 0 {
            return Ok(());
        }
        // Fast path: copy directly from the already-inflated single_buf without zero-filling `dst`.
        let next_decompressed = self.decompressed_bytes.saturating_add(len as u64);
        if next_decompressed <= self.limits.max_decompressed_bytes {
            if let Some(slice) = self.decoder.try_take_buffered(len) {
                dst.extend_from_slice(slice);
                self.decompressed_bytes = next_decompressed;
                return Ok(());
            }
        }
        let mut remaining = len;
        while remaining > 0 {
            let chunk = remaining.min(RECORD_GROW_CHUNK_BYTES);
            let start = dst.len();
            dst.resize(start + chunk, 0);
            let mut written = 0usize;
            while written < chunk {
                let n = self.read_raw(&mut dst[start + written..start + chunk])?;
                if n == 0 {
                    return Err(BcfError::TruncatedInput { context });
                }
                written += n;
            }
            remaining -= chunk;
        }
        Ok(())
    }
}
