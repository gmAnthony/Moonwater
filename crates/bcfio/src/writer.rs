//! Deterministic BGZF GA4GH BCFv2.2 writer reusing `moonwater-bamio`'s `BgzfWriter`.

use std::io::Write;

use moonwater_bamio::BgzfWriter;

use crate::codec::BcfRecordBuf;
use crate::error::BcfError;
use crate::header::BcfHeader;
use crate::BCF_MAGIC_V2_2;

/// Deterministic streaming GA4GH BCFv2.2 writer emitting canonical BGZF blocks
/// (with `MTIME=0, XFL=0, OS=255` and the 28-byte SAMv1 §4.1.2 EOF block).
pub struct BcfWriter<W: Write> {
    bgzf: BgzfWriter<W>,
    record_buf: Vec<u8>,
}

impl<W: Write> BcfWriter<W> {
    /// Construct a BCFv2.2 writer with explicit DEFLATE compression level (`0..=9`)
    /// and worker thread count (`>= 1`; ignored on `wasm32`), immediately writing
    /// the `BCF\x02\x02` magic and NUL-terminated BCF header text.
    pub fn with_threads(
        inner: W,
        header: &BcfHeader,
        compression_level: u32,
        threads: usize,
    ) -> Result<Self, BcfError> {
        let mut bgzf = BgzfWriter::with_threads(inner, compression_level, threads)?;
        let header_text = header.to_bcf_header_text();
        let l_text = header_text
            .len()
            .checked_add(1)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| BcfError::LimitExceeded {
                detail: "BCF header text length exceeds u32::MAX".to_string(),
            })?;

        bgzf.write_all(&BCF_MAGIC_V2_2)?;
        bgzf.write_all(&l_text.to_le_bytes())?;
        bgzf.write_all(header_text.as_bytes())?;
        bgzf.write_all(&[0u8])?;

        Ok(Self {
            bgzf,
            record_buf: Vec::with_capacity(512),
        })
    }

    /// Construct a single-threaded BCFv2.2 writer.
    pub fn new(inner: W, header: &BcfHeader, compression_level: u32) -> Result<Self, BcfError> {
        Self::with_threads(inner, header, compression_level, 1)
    }

    /// Write one binary [`BcfRecordBuf`] (`l_shared`, `l_indiv`, `shared`, `indiv`).
    pub fn write_record(&mut self, rec: &BcfRecordBuf) -> Result<(), BcfError> {
        let l_shared = u32::try_from(rec.shared.len()).map_err(|_| BcfError::LimitExceeded {
            detail: "BCF shared section length exceeds u32::MAX".to_string(),
        })?;
        let l_indiv = u32::try_from(rec.indiv.len()).map_err(|_| BcfError::LimitExceeded {
            detail: "BCF individual section length exceeds u32::MAX".to_string(),
        })?;
        self.record_buf.clear();
        self.record_buf.reserve(
            8usize
                .saturating_add(rec.shared.len())
                .saturating_add(rec.indiv.len()),
        );
        self.record_buf.extend_from_slice(&l_shared.to_le_bytes());
        self.record_buf.extend_from_slice(&l_indiv.to_le_bytes());
        self.record_buf.extend_from_slice(&rec.shared);
        self.record_buf.extend_from_slice(&rec.indiv);
        self.bgzf.write_all(&self.record_buf)?;
        Ok(())
    }

    /// Write pre-serialized, already-validated BCF record frames verbatim to the BGZF stream.
    pub fn write_raw_records(&mut self, bytes: &[u8]) -> Result<(), BcfError> {
        self.bgzf.write_all(bytes).map_err(BcfError::Io)
    }

    /// Flush all buffered uncompressed bytes into BGZF blocks, emit the canonical
    /// 28-byte BGZF EOF block, and return the underlying writer.
    pub fn finish(self) -> Result<W, BcfError> {
        self.bgzf.finish().map_err(BcfError::Io)
    }

    /// Borrow the underlying writer (for streaming WASM drain patterns).
    pub fn inner_mut(&mut self) -> &mut W {
        self.bgzf.inner_mut()
    }
}
