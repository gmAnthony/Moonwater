//! Zero-dependency, `#![forbid(unsafe_code)]` bounded in-process byte pipe for
//! streaming backpressure between linear recipe stages (ADR-0005).
//!
//! Backpressure lives strictly on the boundary (edge) between microtools rather
//! than inside each microtool, keeping core tools synchronous, copy-pasteable,
//! and WASM-friendly while bounding in-flight memory per pipeline edge to
//! `chunk_bytes * max_chunks` (default: 64 KiB × 16 = 1 MiB).

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;

/// Default chunk size flushed across a bounded edge pipe (64 KiB).
pub const DEFAULT_PIPE_CHUNK_BYTES: usize = 64 * 1024;

/// Default maximum queued chunks per edge (16 × 64 KiB = 1 MiB max in-flight).
pub const DEFAULT_PIPE_CAPACITY_CHUNKS: usize = 16;

/// Shared signal distinguishing downstream early-close (`BrokenPipe`) from
/// genuine I/O errors during error precedence resolution.
#[derive(Debug, Clone)]
pub struct PipeCloseFlag(Arc<AtomicBool>);

impl PipeCloseFlag {
    /// Returns `true` if the downstream [`PipeReader`] dropped before EOF and
    /// caused the upstream [`PipeWriter`] to fail with `BrokenPipe`.
    pub fn closed_by_downstream(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Bounded streaming write half of an in-process edge pipe.
///
/// Accumulates small writes up to `chunk_bytes` and sends full chunks over a
/// bounded channel. When the downstream consumer falls behind and all
/// `max_chunks` slots are full, `write()` blocks in the OS kernel without
/// allocating unbounded memory.
pub struct PipeWriter {
    data_tx: Option<SyncSender<Vec<u8>>>,
    recycle_rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    chunk_bytes: usize,
    closed_by_downstream: Arc<AtomicBool>,
}

/// Bounded streaming read half of an in-process edge pipe implementing both
/// [`Read`] and [`BufRead`] directly (zero extra `BufReader` copy layer).
pub struct PipeReader {
    data_rx: Receiver<Vec<u8>>,
    recycle_tx: SyncSender<Vec<u8>>,
    current: Vec<u8>,
    pos: usize,
    eof: bool,
}

/// Construct a bounded in-process byte pipe (`(writer, reader, close_flag)`).
///
/// `chunk_bytes` and `max_chunks` are clamped to `>= 1`.
pub fn bounded_pipe(
    chunk_bytes: usize,
    max_chunks: usize,
) -> (PipeWriter, PipeReader, PipeCloseFlag) {
    let chunk_bytes = chunk_bytes.max(1);
    let max_chunks = max_chunks.max(1);

    let (data_tx, data_rx) = mpsc::sync_channel::<Vec<u8>>(max_chunks);
    let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<u8>>(max_chunks + 2);
    let closed_by_downstream = Arc::new(AtomicBool::new(false));

    let writer = PipeWriter {
        data_tx: Some(data_tx),
        recycle_rx,
        buf: Vec::with_capacity(chunk_bytes),
        chunk_bytes,
        closed_by_downstream: Arc::clone(&closed_by_downstream),
    };
    let reader = PipeReader {
        data_rx,
        recycle_tx,
        current: Vec::new(),
        pos: 0,
        eof: false,
    };
    (writer, reader, PipeCloseFlag(closed_by_downstream))
}

impl PipeWriter {
    /// Discard any buffered unsent bytes and close the pipe immediately without
    /// attempting a trailing flush or marking `closed_by_downstream`.
    ///
    /// Called by an upstream stage that already failed for its own reason so
    /// downstream receives prompt EOF and `closed_by_downstream` remains
    /// accurate for error precedence.
    pub fn abort(&mut self) {
        self.buf.clear();
        self.data_tx = None;
    }

    fn take_buffer(&self) -> Vec<u8> {
        match self.recycle_rx.try_recv() {
            Ok(mut recycled) => {
                recycled.clear();
                recycled
            }
            Err(_) => Vec::with_capacity(self.chunk_bytes),
        }
    }

    fn send_current_chunk(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let Some(tx) = self.data_tx.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "pipe writer already closed",
            ));
        };
        let next_buf = self.take_buffer();
        let chunk = std::mem::replace(&mut self.buf, next_buf);
        if tx.send(chunk).is_err() {
            self.closed_by_downstream.store(true, Ordering::Release);
            // Drop sender so subsequent writes fail immediately without blocking.
            self.data_tx = None;
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "downstream stage closed pipe",
            ));
        }
        Ok(())
    }
}

impl Write for PipeWriter {
    fn write(&mut self, mut input: &[u8]) -> io::Result<usize> {
        let total = input.len();
        while !input.is_empty() {
            let space = self.chunk_bytes.saturating_sub(self.buf.len());
            if space == 0 {
                self.send_current_chunk()?;
                continue;
            }
            let take = input.len().min(space);
            self.buf.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.buf.len() >= self.chunk_bytes {
                self.send_current_chunk()?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_current_chunk()
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        // Best-effort flush of any trailing partial chunk before closing the channel.
        let _ = self.send_current_chunk();
        self.data_tx = None;
    }
}

impl PipeReader {
    fn refill(&mut self) -> io::Result<()> {
        if self.eof {
            return Ok(());
        }
        if !self.current.is_empty() {
            let mut old = std::mem::take(&mut self.current);
            old.clear();
            let _ = self.recycle_tx.try_send(old);
            self.pos = 0;
        }
        match self.data_rx.recv() {
            Ok(chunk) => {
                self.current = chunk;
                self.pos = 0;
            }
            Err(_) => {
                self.eof = true;
            }
        }
        Ok(())
    }
}

impl Read for PipeReader {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        if avail.is_empty() {
            return Ok(0);
        }
        let n = avail.len().min(dst.len());
        dst[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for PipeReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.pos >= self.current.len() && !self.eof {
            self.refill()?;
        }
        Ok(&self.current[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.current.len());
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn round_trips_payload_across_arbitrary_chunk_boundaries() {
        let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let (mut writer, mut reader, flag) = bounded_pipe(4096, 4);

        let expected = payload.clone();
        let prod = thread::spawn(move || {
            // Mix 1-byte writes and multi-chunk writes.
            writer.write_all(&payload[..7]).unwrap();
            for chunk in payload[7..].chunks(13_001) {
                writer.write_all(chunk).unwrap();
            }
            writer.flush().unwrap();
        });

        let mut received = Vec::with_capacity(expected.len());
        reader.read_to_end(&mut received).unwrap();
        prod.join().unwrap();

        assert_eq!(received, expected);
        assert!(!flag.closed_by_downstream());
    }

    #[test]
    fn backpressure_blocks_fast_producer_until_slow_consumer_reads() {
        // Tiny pipe: 2 queued chunks × 1024 B = 2 KiB max in-flight (plus 1 in-progress).
        let (mut writer, mut reader, flag) = bounded_pipe(1024, 2);
        let written_chunks = Arc::new(AtomicUsize::new(0));
        let written_clone = Arc::clone(&written_chunks);

        let prod = thread::spawn(move || {
            let block = vec![b'X'; 1024];
            for _ in 0..64 {
                writer.write_all(&block).unwrap();
                written_clone.fetch_add(1, Ordering::Release);
            }
            writer.flush().unwrap();
        });

        // Give the fast producer time to fill the bounded pipe and block.
        thread::sleep(Duration::from_millis(25));
        let in_flight = written_chunks.load(Ordering::Acquire);
        // Bounded to at most capacity + 1 (in-flight send), strictly far below all 64 chunks.
        assert!(
            in_flight <= 4,
            "expected producer to block under backpressure, but it wrote {in_flight}/64 chunks"
        );

        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        prod.join().unwrap();

        assert_eq!(out.len(), 64 * 1024);
        assert_eq!(written_chunks.load(Ordering::Acquire), 64);
        assert!(!flag.closed_by_downstream());
    }

    #[test]
    fn downstream_early_drop_cancels_upstream_with_broken_pipe_and_flag() {
        let (mut writer, mut reader, flag) = bounded_pipe(1024, 2);

        let prod = thread::spawn(move || {
            let block = vec![b'A'; 1024];
            let mut last_err = None;
            for _ in 0..1000 {
                if let Err(err) = writer.write_all(&block) {
                    last_err = Some(err);
                    break;
                }
            }
            last_err
        });

        let mut first = [0u8; 64];
        reader.read_exact(&mut first).unwrap();
        drop(reader);

        let err = prod
            .join()
            .unwrap()
            .expect("producer must receive BrokenPipe");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert!(flag.closed_by_downstream());
    }
}
