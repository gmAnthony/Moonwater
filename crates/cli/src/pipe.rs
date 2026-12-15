//! Zero-dependency, `#![forbid(unsafe_code)]` bounded in-process byte pipes
//! and 1-to-N zero-copy fan-out edges for streaming backpressure between recipe
//! stages (ADR-0005, ADR-0009).
//!
//! Backpressure lives strictly on the boundary (edge) between microtools rather
//! than inside each microtool, keeping core tools synchronous, copy-pasteable,
//! and WASM-friendly while bounding in-flight memory per linear edge to
//! `chunk_bytes * max_chunks` (default: 64 KiB × 16 = 1 MiB) and per 1-to-K
//! fan-out edge to `O(K * chunk_bytes * max_chunks)` with zero per-sink byte
//! copying via shared `Arc<Vec<u8>>` chunks.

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
    /// Returns `true` if the downstream reader dropped before EOF and
    /// caused the upstream writer to fail with `BrokenPipe`.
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
    stream_aborted: Arc<AtomicBool>,
}

/// Bounded streaming read half of an in-process edge pipe implementing both
/// [`Read`] and [`BufRead`] directly (zero extra `BufReader` copy layer).
pub struct PipeReader {
    data_rx: Receiver<Vec<u8>>,
    recycle_tx: SyncSender<Vec<u8>>,
    current: Vec<u8>,
    pos: usize,
    eof: bool,
    stream_aborted: Arc<AtomicBool>,
    saw_aborted_eof: bool,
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
    let stream_aborted = Arc::new(AtomicBool::new(false));

    let writer = PipeWriter {
        data_tx: Some(data_tx),
        recycle_rx,
        buf: Vec::with_capacity(chunk_bytes),
        chunk_bytes,
        closed_by_downstream: Arc::clone(&closed_by_downstream),
        stream_aborted: Arc::clone(&stream_aborted),
    };
    let reader = PipeReader {
        data_rx,
        recycle_tx,
        current: Vec::new(),
        pos: 0,
        eof: false,
        stream_aborted,
        saw_aborted_eof: false,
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
        self.stream_aborted.store(true, Ordering::Release);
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
            self.stream_aborted.store(true, Ordering::Release);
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
    /// Returns `true` if this reader hit EOF after the upstream [`PipeWriter`]
    /// aborted rather than closing cleanly.
    pub fn saw_aborted_eof(&self) -> bool {
        self.saw_aborted_eof
    }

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
                if self.stream_aborted.load(Ordering::Acquire) {
                    self.saw_aborted_eof = true;
                }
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

/// Zero-copy bounded 1-to-N streaming fan-out writer (ADR-0009).
///
/// Accumulates small writes up to `chunk_bytes`, wraps the filled buffer in
/// `Arc<Vec<u8>>`, and broadcasts `Arc::clone` references into `K` bounded
/// `sync_channel(max_chunks)` queues. If any sink drops early, `FanoutWriter`
/// records `closed_by_downstream` on that sink's [`PipeCloseFlag`], aborts all
/// senders so remaining siblings receive clean EOF, and returns `BrokenPipe`.
pub struct FanoutWriter {
    data_txs: Option<Vec<SyncSender<Arc<Vec<u8>>>>>,
    recycle_rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    chunk_bytes: usize,
    closed_by_downstream: Vec<Arc<AtomicBool>>,
    stream_aborted: Arc<AtomicBool>,
}

/// Zero-copy bounded read half of a 1-to-N fan-out edge implementing [`Read`]
/// and [`BufRead`] directly over shared `Arc<Vec<u8>>` chunks (zero extra
/// `BufReader` copy layer) and recycling finished chunks via `Arc::try_unwrap`.
pub struct FanoutReader {
    data_rx: Receiver<Arc<Vec<u8>>>,
    recycle_tx: SyncSender<Vec<u8>>,
    current: Option<Arc<Vec<u8>>>,
    pos: usize,
    eof: bool,
    stream_aborted: Arc<AtomicBool>,
    saw_aborted_eof: bool,
}

/// Construct a zero-copy bounded 1-to-`num_sinks` fan-out edge
/// (`(writer, readers, close_flags)`).
///
/// `chunk_bytes` and `max_chunks` are clamped to `>= 1`.
pub fn bounded_fanout(
    num_sinks: usize,
    chunk_bytes: usize,
    max_chunks: usize,
) -> (FanoutWriter, Vec<FanoutReader>, Vec<PipeCloseFlag>) {
    let chunk_bytes = chunk_bytes.max(1);
    let max_chunks = max_chunks.max(1);

    let mut data_txs = Vec::with_capacity(num_sinks);
    let mut readers = Vec::with_capacity(num_sinks);
    let mut closed_flags_raw = Vec::with_capacity(num_sinks);
    let mut close_flags = Vec::with_capacity(num_sinks);
    let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<u8>>(max_chunks.saturating_add(2));
    let stream_aborted = Arc::new(AtomicBool::new(false));

    for _ in 0..num_sinks {
        let (tx, rx) = mpsc::sync_channel::<Arc<Vec<u8>>>(max_chunks);
        let flag = Arc::new(AtomicBool::new(false));
        data_txs.push(tx);
        readers.push(FanoutReader {
            data_rx: rx,
            recycle_tx: recycle_tx.clone(),
            current: None,
            pos: 0,
            eof: false,
            stream_aborted: Arc::clone(&stream_aborted),
            saw_aborted_eof: false,
        });
        closed_flags_raw.push(Arc::clone(&flag));
        close_flags.push(PipeCloseFlag(flag));
    }

    let writer = FanoutWriter {
        data_txs: Some(data_txs),
        recycle_rx,
        buf: Vec::with_capacity(chunk_bytes),
        chunk_bytes,
        closed_by_downstream: closed_flags_raw,
        stream_aborted,
    };
    (writer, readers, close_flags)
}

impl FanoutWriter {
    /// Discard any buffered unsent bytes and close all sink channels
    /// immediately without attempting a trailing flush.
    ///
    /// Called by an upstream stage that already failed for its own reason (or
    /// internally when any sink disconnects) so all remaining sibling readers
    /// receive prompt EOF without deadlock.
    pub fn abort(&mut self) {
        self.buf.clear();
        self.stream_aborted.store(true, Ordering::Release);
        self.data_txs = None;
    }

    fn take_buffer(&self) -> Vec<u8> {
        match self.recycle_rx.try_recv() {
            Ok(mut recycled) => {
                recycled.clear();
                if recycled.capacity() < self.chunk_bytes {
                    recycled.reserve(self.chunk_bytes - recycled.capacity());
                }
                recycled
            }
            Err(_) => Vec::with_capacity(self.chunk_bytes),
        }
    }

    fn send_current_chunk(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let Some(txs) = self.data_txs.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "fan-out writer already closed",
            ));
        };
        let next_buf = self.take_buffer();
        let chunk = Arc::new(std::mem::replace(&mut self.buf, next_buf));
        let mut failed_idx = None;
        for (idx, tx) in txs.iter().enumerate() {
            if tx.send(Arc::clone(&chunk)).is_err() {
                failed_idx = Some(idx);
                break;
            }
        }
        if let Some(idx) = failed_idx {
            self.closed_by_downstream[idx].store(true, Ordering::Release);
            self.abort();
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "downstream stage closed fan-out pipe",
            ));
        }
        Ok(())
    }
}

impl Write for FanoutWriter {
    fn write(&mut self, mut input: &[u8]) -> io::Result<usize> {
        if self.data_txs.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "fan-out writer already closed",
            ));
        }
        let total = input.len();
        while !input.is_empty() {
            if self.buf.capacity() == 0 {
                self.buf.reserve(self.chunk_bytes);
            }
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

impl Drop for FanoutWriter {
    fn drop(&mut self) {
        // Best-effort flush of any trailing partial chunk before closing all sink channels.
        let _ = self.send_current_chunk();
        self.data_txs = None;
    }
}

impl FanoutReader {
    /// Returns `true` if this reader observed EOF because the upstream
    /// [`FanoutWriter`] aborted (due to an upstream failure or a sibling sink
    /// disconnecting early) rather than finishing cleanly.
    pub fn saw_aborted_eof(&self) -> bool {
        self.saw_aborted_eof
    }

    fn current_len(&self) -> usize {
        self.current.as_ref().map_or(0, |chunk| chunk.len())
    }

    fn release_current(&mut self) {
        if let Some(arc) = self.current.take() {
            self.pos = 0;
            if let Ok(mut vec) = Arc::try_unwrap(arc) {
                vec.clear();
                let _ = self.recycle_tx.try_send(vec);
            }
        }
    }

    fn refill(&mut self) -> io::Result<()> {
        if self.eof {
            return Ok(());
        }
        // Release our Arc reference before waiting on the next chunk and recycle
        // the backing Vec once the final consumer advances past it.
        self.release_current();
        match self.data_rx.recv() {
            Ok(chunk) => {
                self.current = Some(chunk);
                self.pos = 0;
            }
            Err(_) => {
                self.eof = true;
                if self.stream_aborted.load(Ordering::Acquire) {
                    self.saw_aborted_eof = true;
                }
            }
        }
        Ok(())
    }
}

impl Drop for FanoutReader {
    fn drop(&mut self) {
        self.release_current();
    }
}

impl Read for FanoutReader {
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

impl BufRead for FanoutReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.pos >= self.current_len() && !self.eof {
            self.refill()?;
        }
        Ok(match self.current.as_ref() {
            Some(chunk) => &chunk[self.pos..],
            None => &[],
        })
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.current_len());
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

    #[test]
    fn fanout_round_trips_300kib_payload_identically_to_three_sinks() {
        let payload: Vec<u8> = (0..300_000u32).map(|i| ((i * 31) % 251) as u8).collect();
        let (mut writer, readers, flags) = bounded_fanout(3, 4096, 4);
        assert_eq!(readers.len(), 3);
        assert_eq!(flags.len(), 3);

        let expected = payload.clone();
        let prod = thread::spawn(move || {
            writer.write_all(&payload[..13]).unwrap();
            for chunk in payload[13..].chunks(11_003) {
                writer.write_all(chunk).unwrap();
            }
            writer.flush().unwrap();
        });

        let mut reader_handles = Vec::new();
        for mut reader in readers {
            reader_handles.push(thread::spawn(move || {
                let mut out = Vec::new();
                reader.read_to_end(&mut out).unwrap();
                assert!(!reader.saw_aborted_eof());
                out
            }));
        }

        prod.join().unwrap();
        for handle in reader_handles {
            let received = handle.join().unwrap();
            assert_eq!(received, expected);
        }
        for flag in flags {
            assert!(!flag.closed_by_downstream());
        }
    }

    #[test]
    fn fanout_backpressure_blocks_fast_producer_when_one_sink_is_slow() {
        let (mut writer, mut readers, flags) = bounded_fanout(3, 1024, 2);
        let written_chunks = Arc::new(AtomicUsize::new(0));
        let written_clone = Arc::clone(&written_chunks);

        let prod = thread::spawn(move || {
            let block = vec![b'Z'; 1024];
            for _ in 0..64 {
                writer.write_all(&block).unwrap();
                written_clone.fetch_add(1, Ordering::Release);
            }
            writer.flush().unwrap();
        });

        let mut slow_reader = readers.pop().unwrap();
        // Two fast siblings read concurrently as chunks arrive.
        let fast_handles: Vec<_> = readers
            .into_iter()
            .map(|mut r| {
                thread::spawn(move || {
                    let mut out = Vec::new();
                    r.read_to_end(&mut out).unwrap();
                    out
                })
            })
            .collect();

        // Give the fast producer time to fill the slow sink's 2-slot queue and block.
        thread::sleep(Duration::from_millis(25));
        let in_flight = written_chunks.load(Ordering::Acquire);
        assert!(
            in_flight <= 4,
            "expected producer to block on slow sink backpressure, but it wrote {in_flight}/64 chunks"
        );

        let mut slow_out = Vec::new();
        slow_reader.read_to_end(&mut slow_out).unwrap();
        assert!(!slow_reader.saw_aborted_eof());
        prod.join().unwrap();

        assert_eq!(slow_out.len(), 64 * 1024);
        for handle in fast_handles {
            let out = handle.join().unwrap();
            assert_eq!(out.len(), 64 * 1024);
            assert_eq!(out, slow_out);
        }
        assert_eq!(written_chunks.load(Ordering::Acquire), 64);
        for flag in flags {
            assert!(!flag.closed_by_downstream());
        }
    }

    #[test]
    fn fanout_early_drop_cancels_producer_and_unblocks_siblings_with_eof() {
        let (mut writer, mut readers, flags) = bounded_fanout(3, 1024, 2);

        let prod = thread::spawn(move || {
            let block = vec![b'B'; 1024];
            let mut last_err = None;
            for _ in 0..1000 {
                if let Err(err) = writer.write_all(&block) {
                    last_err = Some(err);
                    break;
                }
            }
            last_err
        });

        // Sink 2 drops early; sinks 0 and 1 keep reading and must terminate cleanly at EOF.
        let mut dropped_reader = readers.pop().unwrap();
        let sibling_handles: Vec<_> = readers
            .into_iter()
            .map(|mut r| {
                thread::spawn(move || {
                    let mut out = Vec::new();
                    r.read_to_end(&mut out).unwrap();
                    (out.len(), r.saw_aborted_eof())
                })
            })
            .collect();

        let mut first = [0u8; 64];
        dropped_reader.read_exact(&mut first).unwrap();
        drop(dropped_reader);

        let err = prod
            .join()
            .unwrap()
            .expect("producer must receive BrokenPipe when a sink drops");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert!(flags[2].closed_by_downstream());
        assert!(!flags[0].closed_by_downstream());
        assert!(!flags[1].closed_by_downstream());

        for handle in sibling_handles {
            let (_len, saw_aborted) = handle.join().unwrap();
            assert!(
                saw_aborted,
                "remaining siblings must observe aborted EOF cleanly"
            );
        }
    }

    #[test]
    fn fanout_recycles_arc_buffers_across_multi_megabyte_three_sink_stream() {
        let (mut writer, readers, flags) = bounded_fanout(3, 16 * 1024, 4);
        let payload: Vec<u8> = (0..(2 * 1024 * 1024 + 333))
            .map(|i| (i % 251) as u8)
            .collect();
        let expected_len = payload.len();

        let prod = thread::spawn({
            let data = payload.clone();
            move || {
                for chunk in data.chunks(4096) {
                    writer.write_all(chunk).unwrap();
                }
                writer.flush().unwrap();
            }
        });

        let handles: Vec<_> = readers
            .into_iter()
            .map(|mut reader| {
                thread::spawn(move || {
                    let mut out = Vec::with_capacity(expected_len);
                    reader.read_to_end(&mut out).unwrap();
                    assert!(!reader.saw_aborted_eof());
                    out
                })
            })
            .collect();

        prod.join().unwrap();
        for handle in handles {
            let sink = handle.join().unwrap();
            assert_eq!(sink, payload);
        }
        for flag in flags {
            assert!(!flag.closed_by_downstream());
        }
    }
}
