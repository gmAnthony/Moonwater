//! Streaming RFC 1952 / BGZF gzip `Read` adapter for CLI `--decompress gzip`.
//!
//! Replaces full-file `Vec<u8>` materialization with bounded-memory chunked
//! decompression backed by [`moonwater_gzip_decompress::PushDecompressor`],
//! preserving exact bomb-guard (`max_output_bytes`), CRC32/ISIZE, multi-member,
//! and trailing-garbage validation in `O(1)` working memory even on multi-tens-of-GB
//! `.fastq.gz` streams.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use moonwater_gzip_decompress::{Error as GzipError, PushDecompressor};

/// Compressed input chunk size pulled from the underlying reader per step (64 KiB).
const GZIP_READ_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum retained decompressed staging capacity before shrinking back down
/// after a high-compression-ratio burst (1 MiB).
const MAX_RETAINED_OUT_CAPACITY: usize = 1024 * 1024;

/// Shared slot capturing the first structured [`moonwater_gzip_decompress::Error`]
/// raised during streaming decompression so CLI callers can map it to the exact
/// ADR-0010 exit code (`2` for `empty_input`/`invalid_gzip`, `4` for `output_too_large`)
/// instead of a generic `io_error`.
pub type GzipErrorSlot = Arc<Mutex<Option<GzipError>>>;

/// Create a fresh empty [`GzipErrorSlot`].
#[must_use]
pub fn new_gzip_error_slot() -> GzipErrorSlot {
    Arc::new(Mutex::new(None))
}

/// Take any recorded [`moonwater_gzip_decompress::Error`] from a [`GzipErrorSlot`].
#[must_use]
pub fn take_gzip_error(slot: &GzipErrorSlot) -> Option<GzipError> {
    slot.lock().ok().and_then(|mut guard| guard.take())
}

fn record_gzip_error(slot: &GzipErrorSlot, err: GzipError) -> io::Error {
    let msg = err.to_string();
    if let Ok(mut guard) = slot.lock() {
        if guard.is_none() {
            *guard = Some(err);
        }
    }
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// Bounded-memory streaming `Read` wrapper around [`PushDecompressor`].
///
/// On construction ([`StreamingGzipReader::new`]), primes the decompressor with
/// the first compressed chunk (`<= 64 KiB`). This immediately rejects empty
/// inputs, non-gzip streams, and small corrupt/bomb files before downstream
/// tools run or output files are created, while streaming arbitrarily large
/// compressed files in `O(1)` memory.
pub struct StreamingGzipReader<R: Read> {
    inner: R,
    decompressor: Option<PushDecompressor>,
    in_buf: Vec<u8>,
    out_buf: Vec<u8>,
    out_pos: usize,
    finished: bool,
    error_slot: GzipErrorSlot,
}

impl<R: Read> StreamingGzipReader<R> {
    /// Construct a new streaming gzip reader without reading any bytes yet.
    #[must_use]
    pub fn new_unprimed(inner: R, max_output_bytes: u64, error_slot: GzipErrorSlot) -> Self {
        Self {
            inner,
            decompressor: Some(PushDecompressor::new(max_output_bytes)),
            in_buf: vec![0u8; GZIP_READ_CHUNK_BYTES],
            out_buf: Vec::new(),
            out_pos: 0,
            finished: false,
            error_slot,
        }
    }

    /// Construct a new streaming gzip reader and prime it with the first chunk.
    ///
    /// # Errors
    /// Returns the structured [`moonwater_gzip_decompress::Error`] immediately if
    /// the initial chunk is empty, fails gzip header/DEFLATE/CRC32/trailing-garbage
    /// validation, or exceeds `max_output_bytes`.
    pub fn new(
        inner: R,
        max_output_bytes: u64,
        error_slot: GzipErrorSlot,
    ) -> Result<Self, GzipError> {
        let mut reader = Self::new_unprimed(inner, max_output_bytes, error_slot);
        reader.prime()?;
        Ok(reader)
    }

    /// Prime the decompressor with the first compressed chunk (`<= 64 KiB`).
    ///
    /// # Errors
    /// Returns the structured [`moonwater_gzip_decompress::Error`] immediately if
    /// the initial chunk is empty, invalid, or exceeds `max_output_bytes`.
    pub fn prime(&mut self) -> Result<(), GzipError> {
        self.prime_first_chunk()
    }

    /// Drain any remaining raw compressed bytes from `inner` without decompressing.
    ///
    /// Used by `verify-receipt` so raw input SHA-256 mismatch is reported even if
    /// gzip decompression failed early on a tampered file.
    ///
    /// # Errors
    /// Propagates any underlying I/O error.
    pub fn drain_raw_to_eof(&mut self) -> io::Result<()> {
        while self.read_compressed_chunk()? > 0 {}
        Ok(())
    }

    fn read_compressed_chunk(&mut self) -> io::Result<usize> {
        loop {
            match self.inner.read(&mut self.in_buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn prime_first_chunk(&mut self) -> Result<(), GzipError> {
        // Read until we have at least one full chunk of decompressed bytes ready
        // or reach EOF, so empty files, invalid magic bytes, and small corrupt/bomb
        // fixtures (including corrupt CRC32 / truncated / trailing garbage) fail
        // before any downstream tool starts, while large multi-GB files stop after
        // the first ~64 KiB and stream in O(1) memory.
        let mut chunk_out = Vec::new();
        while self.out_buf.len() < GZIP_READ_CHUNK_BYTES && !self.finished {
            let n = self.read_compressed_chunk().map_err(GzipError::Io)?;
            if n == 0 {
                self.finished = true;
                if let Some(dec) = self.decompressor.take() {
                    let (rem, _report) = dec.finish()?;
                    self.out_buf.extend_from_slice(&rem);
                }
                break;
            }
            if let Some(dec) = self.decompressor.as_mut() {
                dec.push_into(&self.in_buf[..n], &mut chunk_out)?;
                self.out_buf.extend_from_slice(&chunk_out);
            }
        }
        Ok(())
    }

    /// Consume and validate any unread compressed bytes through EOF.
    ///
    /// Useful after early-stopping tools (such as `seq-detect`) so the gzip
    /// trailer/CRC32 is still validated and any underlying hashing reader hashes
    /// the complete raw `.gz` stream.
    ///
    /// # Errors
    /// Returns any deferred [`moonwater_gzip_decompress::Error`] or underlying I/O error.
    pub fn drain_to_eof(&mut self) -> Result<(), GzipError> {
        self.out_buf.clear();
        self.out_pos = 0;
        while !self.finished {
            let n = self.read_compressed_chunk().map_err(GzipError::Io)?;
            if n == 0 {
                self.finished = true;
                if let Some(dec) = self.decompressor.take() {
                    let (_rem, _report) = dec.finish()?;
                }
                break;
            }
            if let Some(dec) = self.decompressor.as_mut() {
                dec.push_into(&self.in_buf[..n], &mut self.out_buf)?;
                self.out_buf.clear();
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for StreamingGzipReader<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }

        while self.out_pos >= self.out_buf.len() {
            if self.out_buf.capacity() > MAX_RETAINED_OUT_CAPACITY {
                self.out_buf = Vec::new();
            } else {
                self.out_buf.clear();
            }
            self.out_pos = 0;

            if self.finished {
                return Ok(0);
            }

            let n = self.read_compressed_chunk()?;
            if n == 0 {
                self.finished = true;
                if let Some(dec) = self.decompressor.take() {
                    match dec.finish() {
                        Ok((rem, _report)) => {
                            self.out_buf = rem;
                            self.out_pos = 0;
                            if self.out_buf.is_empty() {
                                return Ok(0);
                            }
                        }
                        Err(err) => {
                            return Err(record_gzip_error(&self.error_slot, err));
                        }
                    }
                } else {
                    return Ok(0);
                }
            } else if let Some(dec) = self.decompressor.as_mut() {
                if let Err(err) = dec.push_into(&self.in_buf[..n], &mut self.out_buf) {
                    self.finished = true;
                    self.decompressor = None;
                    return Err(record_gzip_error(&self.error_slot, err));
                }
            }
        }

        let avail = self.out_buf.len() - self.out_pos;
        let to_copy = avail.min(dst.len());
        dst[..to_copy].copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + to_copy]);
        self.out_pos += to_copy;
        if self.out_pos == self.out_buf.len() {
            self.out_buf.clear();
            self.out_pos = 0;
            if self.out_buf.capacity() > MAX_RETAINED_OUT_CAPACITY {
                self.out_buf.shrink_to(GZIP_READ_CHUNK_BYTES * 4);
            }
        }
        Ok(to_copy)
    }
}

/// File writer that defers `File::create` until the first `write` or explicit
/// [`LazyFileWriter::ensure_created`], preventing empty/partial output files
/// from being created when a streaming input fails before emitting output.
pub struct LazyFileWriter {
    path: PathBuf,
    file: Option<File>,
}

impl LazyFileWriter {
    /// Create a lazy file writer targeting `path` without touching the filesystem yet.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            file: None,
        }
    }

    fn open_if_needed(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            self.file = Some(File::create(&self.path)?);
        }
        Ok(self.file.as_mut().expect("file created above"))
    }

    /// Ensure the target file exists on disk (used after successful completion
    /// when a tool legitimately emits zero output bytes).
    ///
    /// # Errors
    /// Propagates any [`io::Error`] from [`File::create`].
    pub fn ensure_created(&mut self) -> io::Result<()> {
        self.open_if_needed().map(|_| ())
    }
}

impl Write for LazyFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.open_if_needed()?.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn compress_gzip(plain: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let cfg = moonwater_bgzf_compress::Config {
            format: moonwater_bgzf_compress::Format::Gzip,
            compression_level: 1,
        };
        moonwater_bgzf_compress::compress(Cursor::new(plain), &mut out, &cfg).unwrap();
        out
    }

    #[test]
    fn streams_multi_megabyte_gzip_without_full_buffering() {
        // 3 MiB payload (> 64 KiB read chunk and > 1 MiB staging shrink threshold).
        let line =
            b"@read\nACGTACGTACGTACGTACGTACGTACGTACGT\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n";
        let mut plain = Vec::with_capacity(3 * 1024 * 1024);
        while plain.len() < 3 * 1024 * 1024 {
            plain.extend_from_slice(line);
        }
        let gz = compress_gzip(&plain);

        let slot = new_gzip_error_slot();
        let mut reader = StreamingGzipReader::new(Cursor::new(gz), u64::MAX, Arc::clone(&slot))
            .expect("valid gzip primes cleanly");
        let mut decoded = Vec::new();
        reader.read_to_end(&mut decoded).expect("streams to EOF");
        assert_eq!(decoded, plain);
        assert!(take_gzip_error(&slot).is_none());
    }

    #[test]
    fn bomb_guard_triggers_mid_stream_and_records_structured_error() {
        let plain = vec![b'A'; 512 * 1024];
        let gz = compress_gzip(&plain);

        let slot = new_gzip_error_slot();
        match StreamingGzipReader::new(Cursor::new(gz), 64 * 1024, Arc::clone(&slot)) {
            Err(GzipError::OutputTooLarge { .. }) => {}
            Ok(mut reader) => {
                let mut sink = Vec::new();
                let err = reader.read_to_end(&mut sink).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::InvalidData);
                assert!(matches!(
                    take_gzip_error(&slot),
                    Some(GzipError::OutputTooLarge { .. })
                ));
            }
            Err(other) => panic!("unexpected error: {other}"),
        }
    }
}
