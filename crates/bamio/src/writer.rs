//! Streaming pure-Rust SAMv1 §4.1 BGZF & §4.2 binary BAM writer.
//!
//! Reuses the ADR-0004/ADR-0012 `flate2` (`miniz_oxide` + `crc32fast`) backend
//! with `#![forbid(unsafe_code)]`, deterministic headers (`MTIME = 0`,
//! `XFL = 0`, `OS = 255`), 65,280-byte BGZF chunking (recursively halved when
//! incompressible payloads approach the 65,536-byte compressed block ceiling),
//! and an unconditional 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` on [`BamWriter::finish`].

use std::io::{self, Write};

use flate2::{Compress, Compression, Crc, FlushCompress, Status};

use crate::error::BamError;
use crate::record::BamRecordBuf;
use crate::{ReferenceSeq, BGZF_EOF_BLOCK};

/// Maximum uncompressed payload bytes per BGZF block (`0xFF00` = 65,280 bytes),
/// matching `htslib`/`bgzip` block partitioning.
pub const BGZF_MAX_ISIZE: usize = 65_280;

/// Strict SAMv1 §4.1 maximum total byte length of any single BGZF block (`BSIZE + 1 <= 65,536`).
pub const BGZF_MAX_BLOCK_SIZE: usize = 65_536;

/// Default DEFLATE compression level (`6`).
pub const DEFAULT_COMPRESSION_LEVEL: u32 = 6;

/// Maximum valid DEFLATE compression level (`0..=9`).
pub const MAX_COMPRESSION_LEVEL: u32 = 9;

/// Fixed BGZF header (18 bytes) + trailer (8 bytes) framing overhead per block.
const BGZF_FRAMING_OVERHEAD: usize = 18 + 8;

/// Deflate `chunk` into `scratch` using a reusable `flate2::Compress` instance.
fn deflate_into_scratch(
    chunk: &[u8],
    compressor: &mut Compress,
    scratch: &mut Vec<u8>,
) -> io::Result<()> {
    compressor.reset();
    scratch.clear();
    let initial_cap = chunk.len().saturating_add(128).max(256);
    if scratch.capacity() < initial_cap {
        scratch.reserve(initial_cap - scratch.capacity());
    }
    let mut consumed = 0usize;
    loop {
        if scratch.len() == scratch.capacity() {
            scratch.reserve(4096);
        }
        let before_in = compressor.total_in();
        let before_out = compressor.total_out();
        let status = compressor
            .compress_vec(&chunk[consumed..], scratch, FlushCompress::Finish)
            .map_err(|e| io::Error::other(format!("DEFLATE compression error: {e}")))?;
        let d_in = (compressor.total_in() - before_in) as usize;
        let d_out = (compressor.total_out() - before_out) as usize;
        consumed += d_in;
        match status {
            Status::StreamEnd => return Ok(()),
            Status::Ok | Status::BufError => {
                if d_in == 0 && d_out == 0 {
                    scratch.reserve(4096);
                }
            }
        }
    }
}

/// Compress a non-empty chunk into one (or recursively halved) SAMv1 §4.1 BGZF block(s),
/// appending exact deterministic bytes into `out` and strictly enforcing
/// `block_len <= 65,536` (`BSIZE <= 65,535`).
pub(crate) fn compress_bgzf_chunk_into(
    chunk: &[u8],
    compressor: &mut Compress,
    scratch: &mut Vec<u8>,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    debug_assert!(!chunk.is_empty());
    debug_assert!(chunk.len() <= BGZF_MAX_ISIZE);

    deflate_into_scratch(chunk, compressor, scratch)?;

    let total_block_len = BGZF_FRAMING_OVERHEAD + scratch.len();
    if total_block_len > BGZF_MAX_BLOCK_SIZE {
        // Incompressible data expanded past the 65,536-byte BGZF ceiling: split deterministically.
        debug_assert!(chunk.len() > 1);
        let mid = chunk.len() / 2;
        compress_bgzf_chunk_into(&chunk[..mid], compressor, scratch, out)?;
        compress_bgzf_chunk_into(&chunk[mid..], compressor, scratch, out)?;
        return Ok(());
    }

    let bsize = (total_block_len - 1) as u16;
    let bsize_le = bsize.to_le_bytes();
    let mut crc = Crc::new();
    crc.update(chunk);
    let crc32_le = crc.sum().to_le_bytes();
    let isize_le = (chunk.len() as u32).to_le_bytes();

    // Deterministic 18-byte SAMv1 §4.1 BGZF header (MTIME=0, XFL=0, OS=255, BC subfield).
    let header: [u8; 18] = [
        0x1f,
        0x8b,
        0x08,
        0x04,
        0x00,
        0x00,
        0x00,
        0x00,
        0x00,
        0xff,
        0x06,
        0x00,
        b'B',
        b'C',
        0x02,
        0x00,
        bsize_le[0],
        bsize_le[1],
    ];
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

    out.reserve(total_block_len);
    out.extend_from_slice(&header);
    out.extend_from_slice(scratch);
    out.extend_from_slice(&trailer);
    Ok(())
}

/// Compress a non-empty chunk into one (or recursively halved) SAMv1 §4.1 BGZF block(s),
/// strictly enforcing `block_len <= 65,536` (`BSIZE <= 65,535`).
fn write_bgzf_chunk<W: Write>(
    chunk: &[u8],
    compressor: &mut Compress,
    scratch: &mut Vec<u8>,
    out_buf: &mut Vec<u8>,
    writer: &mut W,
) -> io::Result<()> {
    out_buf.clear();
    compress_bgzf_chunk_into(chunk, compressor, scratch, out_buf)?;
    writer.write_all(out_buf)
}

#[cfg(not(target_arch = "wasm32"))]
mod parallel_writer {
    use std::collections::BTreeMap;
    use std::io::{self, Write};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::JoinHandle;

    use flate2::{Compress, Compression};

    use super::{compress_bgzf_chunk_into, BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE};

    struct DeflateJob {
        block_id: u64,
        plain: Vec<u8>,
        out: Vec<u8>,
    }

    struct DeflatedBlock {
        block_id: u64,
        plain: Vec<u8>,
        result: io::Result<Vec<u8>>,
    }

    /// Bounded, deadlock-free parallel BGZF block deflater (ADR-0006 / ADR-0017 Pillar 4).
    ///
    /// Preserves exact single-thread block boundaries, recursive halving, and
    /// byte-for-byte BGZF output without requiring `W: Send`.
    pub(super) struct ParallelBgzfDeflater {
        work_tx: Option<mpsc::SyncSender<DeflateJob>>,
        out_rx: Option<mpsc::Receiver<DeflatedBlock>>,
        handles: Vec<JoinHandle<()>>,
        max_in_flight: usize,
        in_flight: usize,
        next_submit_id: u64,
        next_write_id: u64,
        reorder_buf: BTreeMap<u64, io::Result<Vec<u8>>>,
        free_plain_bufs: Vec<Vec<u8>>,
        free_out_bufs: Vec<Vec<u8>>,
    }

    impl ParallelBgzfDeflater {
        pub(super) fn new(level: Compression, threads: usize) -> Self {
            let max_in_flight = threads.saturating_mul(4).max(4);
            let (work_tx, work_rx) = mpsc::sync_channel::<DeflateJob>(max_in_flight);
            let work_rx = Arc::new(Mutex::new(work_rx));
            let (out_tx, out_rx) = mpsc::sync_channel::<DeflatedBlock>(max_in_flight);

            let mut handles = Vec::with_capacity(threads);
            for _ in 0..threads {
                let rx = Arc::clone(&work_rx);
                let tx = out_tx.clone();
                handles.push(std::thread::spawn(move || {
                    let mut compressor = Compress::new(level, false);
                    let mut scratch = Vec::with_capacity(BGZF_MAX_ISIZE + 128);
                    loop {
                        let job = {
                            let guard = rx.lock().expect("bamio bgzf deflate queue poisoned");
                            guard.recv()
                        };
                        let Ok(mut job) = job else {
                            break;
                        };
                        job.out.clear();
                        let res = compress_bgzf_chunk_into(
                            &job.plain,
                            &mut compressor,
                            &mut scratch,
                            &mut job.out,
                        );
                        let msg = DeflatedBlock {
                            block_id: job.block_id,
                            plain: job.plain,
                            result: res.map(|()| job.out),
                        };
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                }));
            }

            Self {
                work_tx: Some(work_tx),
                out_rx: Some(out_rx),
                handles,
                max_in_flight,
                in_flight: 0,
                next_submit_id: 0,
                next_write_id: 0,
                reorder_buf: BTreeMap::new(),
                free_plain_bufs: Vec::with_capacity(max_in_flight),
                free_out_bufs: Vec::with_capacity(max_in_flight),
            }
        }

        pub(super) fn take_plain_buf(&mut self) -> Vec<u8> {
            self.free_plain_bufs
                .pop()
                .map(|mut b| {
                    b.clear();
                    b
                })
                .unwrap_or_else(|| Vec::with_capacity(BGZF_MAX_ISIZE))
        }

        fn drain_ready<W: Write>(&mut self, writer: &mut W) -> io::Result<()> {
            if let Some(out_rx) = self.out_rx.as_ref() {
                while let Ok(msg) = out_rx.try_recv() {
                    self.in_flight -= 1;
                    if self.free_plain_bufs.len() < self.max_in_flight {
                        self.free_plain_bufs.push(msg.plain);
                    }
                    self.reorder_buf.insert(msg.block_id, msg.result);
                }
            }
            self.flush_ordered(writer)
        }

        fn flush_ordered<W: Write>(&mut self, writer: &mut W) -> io::Result<()> {
            while let Some(outcome) = self.reorder_buf.remove(&self.next_write_id) {
                self.next_write_id += 1;
                let bytes = outcome?;
                let write_res = writer.write_all(&bytes);
                if self.free_out_bufs.len() < self.max_in_flight {
                    self.free_out_bufs.push(bytes);
                }
                write_res?;
            }
            Ok(())
        }

        pub(super) fn submit<W: Write>(
            &mut self,
            plain: Vec<u8>,
            writer: &mut W,
        ) -> io::Result<()> {
            self.drain_ready(writer)?;
            while (self.in_flight + self.reorder_buf.len()) >= self.max_in_flight {
                let Some(out_rx) = self.out_rx.as_ref() else {
                    return Err(io::Error::other(
                        "parallel BGZF worker pool closed unexpectedly",
                    ));
                };
                match out_rx.recv() {
                    Ok(msg) => {
                        self.in_flight -= 1;
                        if self.free_plain_bufs.len() < self.max_in_flight {
                            self.free_plain_bufs.push(msg.plain);
                        }
                        self.reorder_buf.insert(msg.block_id, msg.result);
                        self.flush_ordered(writer)?;
                    }
                    Err(_) => {
                        return Err(io::Error::other(
                            "parallel BGZF worker pool exited unexpectedly",
                        ));
                    }
                }
            }

            let out = self
                .free_out_bufs
                .pop()
                .unwrap_or_else(|| Vec::with_capacity(BGZF_MAX_BLOCK_SIZE));
            let job = DeflateJob {
                block_id: self.next_submit_id,
                plain,
                out,
            };
            let Some(tx) = self.work_tx.as_ref() else {
                return Err(io::Error::other(
                    "parallel BGZF worker pool already shut down",
                ));
            };
            tx.send(job)
                .map_err(|_| io::Error::other("parallel BGZF worker pool disconnected"))?;
            self.next_submit_id += 1;
            self.in_flight += 1;
            Ok(())
        }

        pub(super) fn flush_all<W: Write>(&mut self, writer: &mut W) -> io::Result<()> {
            self.drain_ready(writer)?;
            while self.next_write_id < self.next_submit_id {
                let Some(out_rx) = self.out_rx.as_ref() else {
                    return Err(io::Error::other(
                        "parallel BGZF worker pool closed before flush",
                    ));
                };
                match out_rx.recv() {
                    Ok(msg) => {
                        self.in_flight -= 1;
                        if self.free_plain_bufs.len() < self.max_in_flight {
                            self.free_plain_bufs.push(msg.plain);
                        }
                        self.reorder_buf.insert(msg.block_id, msg.result);
                        self.flush_ordered(writer)?;
                    }
                    Err(_) => {
                        return Err(io::Error::other(
                            "parallel BGZF worker pool exited before flush",
                        ));
                    }
                }
            }
            Ok(())
        }

        pub(super) fn shutdown(&mut self) {
            self.work_tx = None;
            self.out_rx = None;
            for handle in self.handles.drain(..) {
                let _ = handle.join();
            }
        }
    }

    impl Drop for ParallelBgzfDeflater {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

/// Deterministic streaming SAMv1 §4.1 BGZF block writer.
///
/// Accumulates uncompressed bytes into a reusable 65,280-byte block buffer,
/// flushes deterministic BGZF blocks as each block fills (single-threaded when
/// `threads == 1` or on `wasm32`, or parallelized across `threads` worker
/// threads on native targets with bit-for-bit identical output), and appends
/// the 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` on [`Self::finish`].
pub struct BgzfWriter<W: Write> {
    inner: W,
    compressor: Compress,
    buf: Vec<u8>,
    scratch: Vec<u8>,
    out_buf: Vec<u8>,
    #[cfg(not(target_arch = "wasm32"))]
    parallel: Option<parallel_writer::ParallelBgzfDeflater>,
}

impl<W: Write> BgzfWriter<W> {
    /// Construct a single-threaded BGZF writer with an explicit DEFLATE level (`0..=9`).
    pub fn new(inner: W, compression_level: u32) -> io::Result<Self> {
        Self::with_threads(inner, compression_level, 1)
    }

    /// Construct a BGZF writer with an explicit DEFLATE level (`0..=9`) and
    /// explicit worker thread count (`>= 1`, ADR-0006 / ADR-0017 Pillar 4).
    ///
    /// On `wasm32`, `threads == 0` is rejected identically and `threads >= 1`
    /// runs the single-threaded path with bit-for-bit identical output.
    pub fn with_threads(inner: W, compression_level: u32, threads: usize) -> io::Result<Self> {
        if compression_level > MAX_COMPRESSION_LEVEL {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("compression level {compression_level} out of range 0..=9"),
            ));
        }
        if threads == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "threads must be >= 1",
            ));
        }
        let level = Compression::new(compression_level);
        #[cfg(not(target_arch = "wasm32"))]
        let parallel = if threads > 1 {
            Some(parallel_writer::ParallelBgzfDeflater::new(level, threads))
        } else {
            None
        };
        Ok(Self {
            inner,
            compressor: Compress::new(level, false),
            buf: Vec::with_capacity(BGZF_MAX_ISIZE),
            scratch: Vec::with_capacity(BGZF_MAX_ISIZE + 128),
            out_buf: Vec::with_capacity(BGZF_MAX_BLOCK_SIZE),
            #[cfg(not(target_arch = "wasm32"))]
            parallel,
        })
    }

    /// Borrow the underlying writer (useful for draining emitted BGZF blocks in streaming WASM).
    #[inline]
    pub fn inner_mut(&mut self) -> &mut W {
        &mut self.inner
    }

    fn emit_full_buf(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(par) = self.parallel.as_mut() {
            let next_buf = par.take_plain_buf();
            let plain = std::mem::replace(&mut self.buf, next_buf);
            return par.submit(plain, &mut self.inner);
        }
        write_bgzf_chunk(
            &self.buf,
            &mut self.compressor,
            &mut self.scratch,
            &mut self.out_buf,
            &mut self.inner,
        )?;
        self.buf.clear();
        Ok(())
    }

    /// Flush any currently buffered uncompressed bytes as a BGZF block (and drain
    /// all in-flight parallel blocks in order when `threads > 1`).
    pub fn flush_block(&mut self) -> io::Result<()> {
        self.emit_full_buf()?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(par) = self.parallel.as_mut() {
            par.flush_all(&mut self.inner)?;
        }
        Ok(())
    }

    /// Flush any remaining buffered bytes, write the 28-byte SAMv1 `BGZF_EOF_BLOCK`,
    /// flush the underlying writer, and return it.
    pub fn finish(mut self) -> io::Result<W> {
        self.flush_block()?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(par) = self.parallel.as_mut() {
            par.shutdown();
        }
        self.inner.write_all(&BGZF_EOF_BLOCK)?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for BgzfWriter<W> {
    fn write(&mut self, mut data: &[u8]) -> io::Result<usize> {
        let total = data.len();
        while !data.is_empty() {
            if self.buf.is_empty() && data.len() >= BGZF_MAX_ISIZE {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(par) = self.parallel.as_mut() {
                    let mut plain = par.take_plain_buf();
                    plain.extend_from_slice(&data[..BGZF_MAX_ISIZE]);
                    par.submit(plain, &mut self.inner)?;
                    data = &data[BGZF_MAX_ISIZE..];
                    continue;
                }
                write_bgzf_chunk(
                    &data[..BGZF_MAX_ISIZE],
                    &mut self.compressor,
                    &mut self.scratch,
                    &mut self.out_buf,
                    &mut self.inner,
                )?;
                data = &data[BGZF_MAX_ISIZE..];
            } else {
                let space = BGZF_MAX_ISIZE - self.buf.len();
                let take = space.min(data.len());
                self.buf.extend_from_slice(&data[..take]);
                data = &data[take..];
                if self.buf.len() == BGZF_MAX_ISIZE {
                    self.emit_full_buf()?;
                }
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Zero-copy borrowed view of all fields required to serialize one SAMv1 §4.2 BAM record.
#[derive(Debug, Clone, Copy)]
pub struct BamRecordWriteRef<'a> {
    pub ref_id: i32,
    pub pos: i32,
    pub mapq: u8,
    pub bin: u16,
    pub flag: u16,
    pub next_ref_id: i32,
    pub next_pos: i32,
    pub tlen: i32,
    /// Read name bytes WITHOUT trailing NUL terminator (`1..=254` bytes, no interior NUL).
    pub read_name: &'a [u8],
    /// Inline 32-bit CIGAR words (`<= 65,535` words).
    pub cigar: &'a [u32],
    /// Sequence length (`l_seq`).
    pub l_seq: u32,
    /// Packed 4-bit SAMv1 sequence bytes (`(l_seq + 1) / 2` bytes).
    pub seq_packed: &'a [u8],
    /// Raw Phred quality bytes (`l_seq` bytes, no +33 offset).
    pub qual: &'a [u8],
    /// Raw SAMv1 §4.2.4 auxiliary data bytes.
    pub aux: &'a [u8],
}

impl<'a> BamRecordWriteRef<'a> {
    /// Borrow all fields verbatim from an existing [`BamRecordBuf`].
    #[inline]
    pub fn from_record(rec: &'a BamRecordBuf) -> Self {
        Self {
            ref_id: rec.ref_id(),
            pos: rec.pos(),
            mapq: rec.mapq(),
            bin: rec.bin(),
            flag: rec.flag(),
            next_ref_id: rec.next_ref_id(),
            next_pos: rec.next_pos(),
            tlen: rec.tlen(),
            read_name: rec.read_name_bytes(),
            cigar: rec.cigar_words(),
            l_seq: rec.l_seq(),
            seq_packed: rec.seq_packed(),
            qual: rec.qual_bytes(),
            aux: rec.aux_bytes(),
        }
    }
}

/// Streaming pure-Rust SAMv1 §4.2 binary BAM writer layered over [`BgzfWriter`].
pub struct BamWriter<W: Write> {
    bgzf: BgzfWriter<W>,
    n_ref: u32,
    record_index: u64,
    record_scratch: Vec<u8>,
}

impl<W: Write> BamWriter<W> {
    /// Open a single-threaded streaming BGZF BAM writer and emit the `BAM\x01`
    /// magic, SAM header text (`l_text` + `header_text`), and reference sequence
    /// dictionary (`n_ref` + entries).
    pub fn new(
        writer: W,
        header_text: &[u8],
        references: &[ReferenceSeq],
        compression_level: u32,
    ) -> Result<Self, BamError> {
        Self::with_threads(writer, header_text, references, compression_level, 1)
    }

    /// Open a streaming BGZF BAM writer with an explicit worker thread count
    /// (`>= 1`) for deterministic parallel BGZF block deflation (ADR-0006 / ADR-0017 Pillar 4).
    pub fn with_threads(
        writer: W,
        header_text: &[u8],
        references: &[ReferenceSeq],
        compression_level: u32,
        threads: usize,
    ) -> Result<Self, BamError> {
        let mut bgzf =
            BgzfWriter::with_threads(writer, compression_level, threads).map_err(BamError::Io)?;
        let l_text = u32::try_from(header_text.len()).map_err(|_| BamError::Overflow)?;
        let n_ref = u32::try_from(references.len()).map_err(|_| BamError::Overflow)?;

        bgzf.write_all(b"BAM\x01").map_err(BamError::Io)?;
        bgzf.write_all(&l_text.to_le_bytes())
            .map_err(BamError::Io)?;
        bgzf.write_all(header_text).map_err(BamError::Io)?;
        bgzf.write_all(&n_ref.to_le_bytes()).map_err(BamError::Io)?;

        for r in references {
            if r.name.is_empty() || r.name.as_bytes().contains(&0) {
                return Err(BamError::InvalidRefName(
                    "reference name must be non-empty and contain no NUL bytes".to_string(),
                ));
            }
            let l_name = r
                .name
                .len()
                .checked_add(1)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(BamError::Overflow)?;
            bgzf.write_all(&l_name.to_le_bytes())
                .map_err(BamError::Io)?;
            bgzf.write_all(r.name.as_bytes()).map_err(BamError::Io)?;
            bgzf.write_all(&[0u8]).map_err(BamError::Io)?;
            bgzf.write_all(&r.length.to_le_bytes())
                .map_err(BamError::Io)?;
        }

        Ok(Self {
            bgzf,
            n_ref,
            record_index: 0,
            record_scratch: Vec::with_capacity(512),
        })
    }

    /// Borrow the underlying compressed sink (for incremental draining in `moonwater-stream-v1`).
    #[inline]
    pub fn inner_mut(&mut self) -> &mut W {
        self.bgzf.inner_mut()
    }

    /// Write pre-serialized, already-validated BAM alignment record bytes verbatim
    /// to the underlying BGZF stream (used by deterministic parallel workers).
    pub fn write_raw_records(&mut self, bytes: &[u8], record_count: u64) -> Result<(), BamError> {
        self.bgzf.write_all(bytes).map_err(BamError::Io)?;
        self.record_index = self
            .record_index
            .checked_add(record_count)
            .ok_or(BamError::Overflow)?;
        Ok(())
    }

    /// Write an existing [`BamRecordBuf`] verbatim to the BGZF BAM stream.
    pub fn write_record(&mut self, rec: &BamRecordBuf) -> Result<(), BamError> {
        let parts = BamRecordWriteRef::from_record(rec);
        self.write_record_parts(&parts)
    }

    /// Write a BAM alignment record from borrowed parts with strict SAMv1 §4.2 validation.
    pub fn write_record_parts(&mut self, rec: &BamRecordWriteRef<'_>) -> Result<(), BamError> {
        encode_record_into(rec, self.record_index, self.n_ref, &mut self.record_scratch)?;
        self.bgzf
            .write_all(&self.record_scratch)
            .map_err(BamError::Io)?;
        self.record_index = self.record_index.checked_add(1).ok_or(BamError::Overflow)?;
        Ok(())
    }

    /// Flush any pending BGZF block, emit the canonical 28-byte SAMv1 §4.1.2
    /// `BGZF_EOF_BLOCK`, flush the underlying writer, and return it.
    pub fn finish(self) -> Result<W, BamError> {
        self.bgzf.finish().map_err(BamError::Io)
    }
}

/// Validate and serialize a single SAMv1 §4.2 binary BAM alignment record into `out`.
///
/// Clears `out` before appending; callers batching multiple records can pass a
/// per-record scratch buffer or copy the serialized slice.
pub fn encode_record_into(
    rec: &BamRecordWriteRef<'_>,
    record_idx: u64,
    n_ref: u32,
    out: &mut Vec<u8>,
) -> Result<(), BamError> {
    out.clear();
    append_encoded_record(rec, record_idx, n_ref, out)
}

fn append_encoded_record(
    rec: &BamRecordWriteRef<'_>,
    record_idx: u64,
    n_ref: u32,
    out: &mut Vec<u8>,
) -> Result<(), BamError> {
    let n_ref_i32 = i32::try_from(n_ref).unwrap_or(i32::MAX);
    if rec.ref_id < -1 || rec.ref_id >= n_ref_i32 {
        return Err(BamError::InvalidRefId {
            record: record_idx,
            field: "refID",
            value: rec.ref_id,
            reference_count: n_ref,
        });
    }
    if rec.next_ref_id < -1 || rec.next_ref_id >= n_ref_i32 {
        return Err(BamError::InvalidRefId {
            record: record_idx,
            field: "next_refID",
            value: rec.next_ref_id,
            reference_count: n_ref,
        });
    }
    if rec.read_name.is_empty() || rec.read_name.len() > 254 || rec.read_name.contains(&0) {
        return Err(BamError::InvalidReadName {
            record: record_idx,
            message: "read name must be 1..=254 bytes without NUL".to_string(),
        });
    }
    let l_read_name = (rec.read_name.len() + 1) as u8;

    let n_cigar_op =
        u16::try_from(rec.cigar.len()).map_err(|_| BamError::InvalidRecordFraming {
            record: record_idx,
            message: "inline CIGAR op count exceeds 65535".to_string(),
        })?;

    let expected_seq_bytes = (rec.l_seq as usize).div_ceil(2);
    if rec.seq_packed.len() != expected_seq_bytes {
        return Err(BamError::InvalidRecordFraming {
            record: record_idx,
            message: "packed SEQ byte length does not match (l_seq + 1) / 2".to_string(),
        });
    }
    if rec.qual.len() != rec.l_seq as usize {
        return Err(BamError::InvalidRecordFraming {
            record: record_idx,
            message: "QUAL byte length does not match l_seq".to_string(),
        });
    }

    let block_size_usize = 32usize
        .checked_add(usize::from(l_read_name))
        .and_then(|v| v.checked_add(rec.cigar.len().checked_mul(4)?))
        .and_then(|v| v.checked_add(rec.seq_packed.len()))
        .and_then(|v| v.checked_add(rec.qual.len()))
        .and_then(|v| v.checked_add(rec.aux.len()))
        .ok_or(BamError::Overflow)?;
    let block_size = u32::try_from(block_size_usize).map_err(|_| BamError::Overflow)?;

    let bin_mq_nl =
        (u32::from(rec.bin) << 16) | (u32::from(rec.mapq) << 8) | u32::from(l_read_name);
    let flag_nc = (u32::from(rec.flag) << 16) | u32::from(n_cigar_op);

    out.reserve(block_size_usize + 4);
    out.extend_from_slice(&block_size.to_le_bytes());
    out.extend_from_slice(&rec.ref_id.to_le_bytes());
    out.extend_from_slice(&rec.pos.to_le_bytes());
    out.extend_from_slice(&bin_mq_nl.to_le_bytes());
    out.extend_from_slice(&flag_nc.to_le_bytes());
    out.extend_from_slice(&rec.l_seq.to_le_bytes());
    out.extend_from_slice(&rec.next_ref_id.to_le_bytes());
    out.extend_from_slice(&rec.next_pos.to_le_bytes());
    out.extend_from_slice(&rec.tlen.to_le_bytes());
    out.extend_from_slice(rec.read_name);
    out.push(0);
    for &word in rec.cigar {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(rec.seq_packed);
    out.extend_from_slice(rec.qual);
    out.extend_from_slice(rec.aux);
    Ok(())
}

/// SAMv1 §5.3 `reg2bin(beg, end)` BAI indexing bin calculation for 0-based
/// half-open alignment span `[beg, end)`.
///
/// For unmapped or zero-length spans, SAMv1 §4.2.1 specifies `reg2bin(pos, pos + 1)`
/// (with `pos = -1` yielding bin `4680`).
#[inline]
pub const fn reg2bin(beg: i32, end: i32) -> u16 {
    if beg < 0 {
        return 4680;
    }
    let end_adj = if end > beg { end - 1 } else { beg };
    if (beg >> 14) == (end_adj >> 14) {
        return (((1 << 15) - 1) / 7 + (beg >> 14)) as u16;
    }
    if (beg >> 17) == (end_adj >> 17) {
        return (((1 << 12) - 1) / 7 + (beg >> 17)) as u16;
    }
    if (beg >> 20) == (end_adj >> 20) {
        return (((1 << 9) - 1) / 7 + (beg >> 20)) as u16;
    }
    if (beg >> 23) == (end_adj >> 23) {
        return (((1 << 6) - 1) / 7 + (beg >> 23)) as u16;
    }
    if (beg >> 26) == (end_adj >> 26) {
        return (1 + (beg >> 26)) as u16;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BamReader, Limits, PushBamDecoder};

    #[test]
    fn round_trips_header_only_and_records_via_reader_and_push_decoder() {
        let header_text =
            b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@RG\tID:rg1\tSM:S1\n";
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 1000,
        }];

        // 1. Header-only BAM round-trip.
        let writer = BamWriter::new(Vec::new(), header_text, &refs, 6).unwrap();
        let empty_bam = writer.finish().unwrap();
        assert!(empty_bam.ends_with(&BGZF_EOF_BLOCK));

        let mut reader =
            BamReader::new_with_header_text(empty_bam.as_slice(), Limits::default()).unwrap();
        assert_eq!(
            reader.header().header_text.as_deref(),
            Some(header_text.as_slice())
        );
        assert_eq!(reader.header().sort_order.as_deref(), Some("coordinate"));
        assert_eq!(reader.header().references, refs);
        let mut rec = BamRecordBuf::new();
        assert!(!reader.next_record(&mut rec).unwrap());
        assert!(reader.finish(true).unwrap());

        // 2. Multi-record BAM round-trip with SEQ, QUAL, CIGAR, and aux tags.
        let mut writer = BamWriter::new(Vec::new(), header_text, &refs, 6).unwrap();
        let cigar = [4u32 << 4]; // 4M
        let seq_packed = [0x12u8, 0x48u8]; // A C G T
        let qual = [30u8, 35, 40, 25];
        let aux = b"RGZrg1\0NMc\x00";
        writer
            .write_record_parts(&BamRecordWriteRef {
                ref_id: 0,
                pos: 100,
                mapq: 60,
                bin: reg2bin(100, 104),
                flag: 99,
                next_ref_id: 0,
                next_pos: 200,
                tlen: 104,
                read_name: b"read_001",
                cigar: &cigar,
                l_seq: 4,
                seq_packed: &seq_packed,
                qual: &qual,
                aux,
            })
            .unwrap();
        let bam_bytes = writer.finish().unwrap();

        let mut reader =
            BamReader::new_with_header_text(bam_bytes.as_slice(), Limits::default()).unwrap();
        assert!(reader.next_record(&mut rec).unwrap());
        assert_eq!(rec.ref_id(), 0);
        assert_eq!(rec.pos(), 100);
        assert_eq!(rec.mapq(), 60);
        assert_eq!(rec.bin(), reg2bin(100, 104));
        assert_eq!(rec.flag(), 99);
        assert_eq!(rec.read_name_bytes(), b"read_001");
        assert_eq!(rec.cigar_words(), &cigar);
        assert_eq!(rec.seq_packed(), &seq_packed);
        assert_eq!(rec.qual_bytes(), &qual);
        assert_eq!(rec.aux_bytes(), aux);
        assert!(!reader.next_record(&mut rec).unwrap());
        assert!(reader.finish(true).unwrap());

        // Push decoder chunk-size invariance (1-byte chunks) with header text retained.
        let mut push = PushBamDecoder::with_options(Limits::default(), true, true);
        let mut seen = 0usize;
        let mut on_rec = |hdr: &crate::BamHeader, r: &BamRecordBuf| -> Result<(), ()> {
            assert_eq!(hdr.header_text.as_deref(), Some(header_text.as_slice()));
            assert_eq!(r.read_name_bytes(), b"read_001");
            assert_eq!(r.aux_bytes(), aux);
            seen += 1;
            Ok(())
        };
        for chunk in bam_bytes.chunks(1) {
            push.push(chunk, &mut on_rec).unwrap();
        }
        let (hdr, has_eof) = push.finish(&mut on_rec).unwrap();
        assert_eq!(hdr.header_text.as_deref(), Some(header_text.as_slice()));
        assert!(has_eof);
        assert_eq!(seen, 1);
    }

    #[test]
    fn bgzf_writer_splits_high_entropy_incompressible_payload_within_ceiling() {
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut payload = vec![0u8; BGZF_MAX_ISIZE * 2 + 777];
        for b in &mut payload {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            *b = (z ^ (z >> 31)) as u8;
        }
        let mut w = BgzfWriter::new(Vec::new(), 6).unwrap();
        w.write_all(&payload).unwrap();
        let compressed = w.finish().unwrap();
        assert!(compressed.ends_with(&BGZF_EOF_BLOCK));

        // Walk BGZF blocks and verify every BSIZE <= 65535 and decompressed bytes match.
        let mut pos = 0usize;
        while pos < compressed.len() {
            assert_eq!(&compressed[pos..pos + 4], &[0x1f, 0x8b, 0x08, 0x04]);
            let bsize = u16::from_le_bytes([compressed[pos + 16], compressed[pos + 17]]);
            let block_len = usize::from(bsize) + 1;
            assert!(block_len <= BGZF_MAX_BLOCK_SIZE);
            pos += block_len;
        }
        assert_eq!(pos, compressed.len());

        let mut dec = flate2::read::MultiGzDecoder::new(compressed.as_slice());
        let mut round_trip = Vec::new();
        io::Read::read_to_end(&mut dec, &mut round_trip).unwrap();
        assert_eq!(round_trip, payload);
    }

    #[test]
    fn parallel_bgzf_writer_matches_single_thread_bit_for_bit() {
        // Mix compressible text + high-entropy incompressible blocks across > 8 BGZF blocks.
        let mut state: u64 = 0xCAFE_BABE_1234_5678;
        let mut payload = Vec::with_capacity(BGZF_MAX_ISIZE * 9 + 1234);
        for block in 0..9 {
            if block % 3 == 0 {
                let pattern = b"ACGTACGTNNTTGGCCAA0123456789\n";
                while payload.len() < (block + 1) * BGZF_MAX_ISIZE {
                    payload.extend_from_slice(pattern);
                }
                payload.truncate((block + 1) * BGZF_MAX_ISIZE);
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
        payload.extend_from_slice(&[b'X'; 1234]);

        let mut w1 = BgzfWriter::with_threads(Vec::new(), 6, 1).unwrap();
        w1.write_all(&payload).unwrap();
        let baseline = w1.finish().unwrap();

        for threads in [2usize, 4, 8] {
            let mut wn = BgzfWriter::with_threads(Vec::new(), 6, threads).unwrap();
            // Feed in awkward prime-sized chunks to verify chunk-size invariance too.
            for chunk in payload.chunks(4099) {
                wn.write_all(chunk).unwrap();
            }
            let got = wn.finish().unwrap();
            assert_eq!(got, baseline, "BgzfWriter 1T != {threads}T mismatch");
        }

        // threads == 0 rejected cleanly.
        assert!(BgzfWriter::with_threads(Vec::new(), 6, 0).is_err());

        // Early drop joins worker threads cleanly without hanging.
        {
            let mut wn = BgzfWriter::with_threads(Vec::new(), 6, 4).unwrap();
            wn.write_all(&payload[..BGZF_MAX_ISIZE * 3]).unwrap();
        }
    }

    #[test]
    fn bgzf_reused_compress_matches_fresh_deflate_encoder_bit_for_bit() {
        let mut state: u64 = 0xDEAD_BEEF_0123_4567;
        let mut payload = Vec::with_capacity(BGZF_MAX_ISIZE * 4 + 321);
        for block in 0..4 {
            if block % 2 == 0 {
                let pattern = b"@read_001\nACGTACGTNNTTGGCCAA\n+\nIIIIIIIIIIIIIIIIII\n";
                while payload.len() < (block + 1) * BGZF_MAX_ISIZE {
                    payload.extend_from_slice(pattern);
                }
                payload.truncate((block + 1) * BGZF_MAX_ISIZE);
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
        payload.extend_from_slice(&[b'Z'; 321]);

        fn ref_compress_chunk(chunk: &[u8], level: Compression, out: &mut Vec<u8>) {
            let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), level);
            enc.write_all(chunk).unwrap();
            let cdata = enc.finish().unwrap();
            let total_block_len = BGZF_FRAMING_OVERHEAD + cdata.len();
            if total_block_len > BGZF_MAX_BLOCK_SIZE {
                let mid = chunk.len() / 2;
                ref_compress_chunk(&chunk[..mid], level, out);
                ref_compress_chunk(&chunk[mid..], level, out);
                return;
            }
            let bsize = (total_block_len - 1) as u16;
            let bsize_le = bsize.to_le_bytes();
            let mut crc = Crc::new();
            crc.update(chunk);
            out.extend_from_slice(&[
                0x1f,
                0x8b,
                0x08,
                0x04,
                0,
                0,
                0,
                0,
                0,
                0xff,
                6,
                0,
                b'B',
                b'C',
                2,
                0,
                bsize_le[0],
                bsize_le[1],
            ]);
            out.extend_from_slice(&cdata);
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        }

        let mut expected = Vec::new();
        for chunk in payload.chunks(BGZF_MAX_ISIZE) {
            ref_compress_chunk(chunk, Compression::new(6), &mut expected);
        }
        expected.extend_from_slice(&BGZF_EOF_BLOCK);

        let mut w = BgzfWriter::new(Vec::new(), 6).unwrap();
        w.write_all(&payload).unwrap();
        let got = w.finish().unwrap();
        assert_eq!(got, expected);
    }
}
