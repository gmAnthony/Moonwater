//! Deterministic streaming SAMv1 §4.1 BGZF block writer with optional
//! order-preserving parallel DEFLATE compression on native targets.

use std::io::{self, Write};

use flate2::{Compress, Compression};

use crate::block::compress_bgzf_chunk_into;
use crate::{BGZF_EOF_BLOCK, BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE, MAX_COMPRESSION_LEVEL};

/// Exact byte and block counts recorded by [`BgzfWriter::finish_with_stats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BgzfWriteStats {
    /// Total uncompressed input bytes fed into the writer.
    pub input_bytes: u64,
    /// Total compressed BGZF output bytes written (including the 28-byte EOF block).
    pub output_bytes: u64,
    /// Total BGZF blocks emitted (including the trailing 28-byte EOF block).
    pub blocks: u64,
}

fn write_bgzf_chunk<W: Write>(
    chunk: &[u8],
    compressor: &mut Compress,
    out_buf: &mut Vec<u8>,
    writer: &mut W,
) -> io::Result<(u64, u64)> {
    out_buf.clear();
    let emitted = compress_bgzf_chunk_into(chunk, compressor, out_buf)?;
    writer.write_all(out_buf)?;
    Ok((out_buf.len() as u64, emitted))
}

#[cfg(not(target_arch = "wasm32"))]
mod parallel_writer {
    use std::collections::BTreeMap;
    use std::io::{self, Write};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::JoinHandle;

    use flate2::{Compress, Compression};

    use crate::block::compress_bgzf_chunk_into;
    use crate::{BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE};

    struct DeflateJob {
        block_id: u64,
        plain: Vec<u8>,
        out: Vec<u8>,
    }

    struct DeflatedBlock {
        block_id: u64,
        plain: Vec<u8>,
        result: io::Result<(Vec<u8>, u64)>,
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
        reorder_buf: BTreeMap<u64, io::Result<(Vec<u8>, u64)>>,
        free_plain_bufs: Vec<Vec<u8>>,
        free_out_bufs: Vec<Vec<u8>>,
        pub(super) output_bytes: u64,
        pub(super) blocks: u64,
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
                    loop {
                        let job = {
                            let guard = rx.lock().expect("bgzf deflate queue poisoned");
                            guard.recv()
                        };
                        let Ok(mut job) = job else {
                            break;
                        };
                        job.out.clear();
                        let res =
                            compress_bgzf_chunk_into(&job.plain, &mut compressor, &mut job.out);
                        let msg = DeflatedBlock {
                            block_id: job.block_id,
                            plain: job.plain,
                            result: res.map(|emitted| (job.out, emitted)),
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
                output_bytes: 0,
                blocks: 0,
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
                let (bytes, emitted) = outcome?;
                let written = bytes.len() as u64;
                let write_res = writer.write_all(&bytes);
                if self.free_out_bufs.len() < self.max_in_flight {
                    self.free_out_bufs.push(bytes);
                }
                write_res?;
                self.output_bytes = self.output_bytes.saturating_add(written);
                self.blocks = self.blocks.saturating_add(emitted);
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
                .unwrap_or_else(|| Vec::with_capacity(BGZF_MAX_BLOCK_SIZE + 128));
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
    out_buf: Vec<u8>,
    input_bytes: u64,
    output_bytes: u64,
    blocks: u64,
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
            out_buf: Vec::with_capacity(BGZF_MAX_BLOCK_SIZE + 128),
            input_bytes: 0,
            output_bytes: 0,
            blocks: 0,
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
        let (written, emitted) = write_bgzf_chunk(
            &self.buf,
            &mut self.compressor,
            &mut self.out_buf,
            &mut self.inner,
        )?;
        self.output_bytes = self.output_bytes.saturating_add(written);
        self.blocks = self.blocks.saturating_add(emitted);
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
    /// flush the underlying writer, and return `(inner, stats)`.
    pub fn finish_with_stats(mut self) -> io::Result<(W, BgzfWriteStats)> {
        self.flush_block()?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(par) = self.parallel.as_mut() {
            par.shutdown();
            self.output_bytes = self.output_bytes.saturating_add(par.output_bytes);
            self.blocks = self.blocks.saturating_add(par.blocks);
            par.output_bytes = 0;
            par.blocks = 0;
        }
        self.inner.write_all(&BGZF_EOF_BLOCK)?;
        self.inner.flush()?;
        self.output_bytes = self
            .output_bytes
            .saturating_add(BGZF_EOF_BLOCK.len() as u64);
        self.blocks = self.blocks.saturating_add(1);
        let stats = BgzfWriteStats {
            input_bytes: self.input_bytes,
            output_bytes: self.output_bytes,
            blocks: self.blocks,
        };
        Ok((self.inner, stats))
    }

    /// Flush any remaining buffered bytes, write the 28-byte SAMv1 `BGZF_EOF_BLOCK`,
    /// flush the underlying writer, and return it.
    pub fn finish(self) -> io::Result<W> {
        let (inner, _) = self.finish_with_stats()?;
        Ok(inner)
    }
}

impl<W: Write> Write for BgzfWriter<W> {
    fn write(&mut self, mut data: &[u8]) -> io::Result<usize> {
        let total = data.len();
        self.input_bytes = self.input_bytes.saturating_add(total as u64);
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
                let (written, emitted) = write_bgzf_chunk(
                    &data[..BGZF_MAX_ISIZE],
                    &mut self.compressor,
                    &mut self.out_buf,
                    &mut self.inner,
                )?;
                self.output_bytes = self.output_bytes.saturating_add(written);
                self.blocks = self.blocks.saturating_add(emitted);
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
