//! Streaming BGZF/gzip + SAMv1 §4.2 binary BAM reader with rolling 28-byte
//! BGZF EOF detection and incremental decompression-bomb limits.

use std::io::{self, BufReader, Read};

use flate2::bufread::MultiGzDecoder;

use crate::error::BamError;
use crate::record::BamRecordBuf;
use crate::{BamHeader, Limits, ReferenceSeq, BGZF_EOF_BLOCK};

/// Streaming I/O buffer size (64 KiB).
const IO_CHUNK_BYTES: usize = 64 * 1024;

/// Fixed scratch buffer size (8 KiB) for header text streaming.
const SCRATCH_BYTES: usize = 8 * 1024;

/// Incremental allocation chunk size (64 KiB) when reading variable record sections.
const RECORD_GROW_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum buffered `@HD` line length when scanning SAM header text for `SO:`.
const MAX_HD_LINE_BYTES: usize = 64 * 1024;

/// Wrapper around the raw compressed input stream that replays any validated
/// leading prefix bytes, maintains a fixed 28-byte rolling tail window for
/// SAMv1 §4.1.2 BGZF EOF marker detection, and captures genuine underlying I/O errors.
struct PrefixedBgzfReader<R> {
    prefix: Vec<u8>,
    prefix_pos: usize,
    inner: R,
    tail: [u8; 28],
    tail_len: usize,
    io_error: Option<io::Error>,
}

impl<R: Read> PrefixedBgzfReader<R> {
    fn new(inner: R, prefix: Vec<u8>) -> Self {
        let mut reader = Self {
            prefix,
            prefix_pos: 0,
            inner,
            tail: [0u8; 28],
            tail_len: 0,
            io_error: None,
        };
        let mut tail = [0u8; 28];
        let tail_len = if reader.prefix.len() >= 28 {
            tail.copy_from_slice(&reader.prefix[reader.prefix.len() - 28..]);
            28
        } else {
            let n = reader.prefix.len();
            tail[..n].copy_from_slice(&reader.prefix);
            n
        };
        reader.tail = tail;
        reader.tail_len = tail_len;
        reader
    }

    fn has_bgzf_eof(&self) -> bool {
        self.tail_len == 28 && self.tail == BGZF_EOF_BLOCK
    }

    fn push_tail(&mut self, bytes: &[u8]) {
        let n = bytes.len();
        if n == 0 {
            return;
        }
        if n >= 28 {
            self.tail.copy_from_slice(&bytes[n - 28..]);
            self.tail_len = 28;
        } else if self.tail_len + n <= 28 {
            self.tail[self.tail_len..self.tail_len + n].copy_from_slice(bytes);
            self.tail_len += n;
        } else {
            let keep = 28 - n;
            self.tail
                .copy_within(self.tail_len - keep..self.tail_len, 0);
            self.tail[keep..28].copy_from_slice(bytes);
            self.tail_len = 28;
        }
    }
}

impl<R: Read> Read for PrefixedBgzfReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.prefix_pos < self.prefix.len() {
            let avail = self.prefix.len() - self.prefix_pos;
            let n = avail.min(buf.len());
            buf[..n].copy_from_slice(&self.prefix[self.prefix_pos..self.prefix_pos + n]);
            self.prefix_pos += n;
            return Ok(n);
        }
        loop {
            match self.inner.read(buf) {
                Ok(n) => {
                    self.push_tail(&buf[..n]);
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let kind = err.kind();
                    let msg = err.to_string();
                    self.io_error = Some(io::Error::new(kind, msg));
                    return Err(err);
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod parallel {
    use std::collections::BTreeMap;
    use std::io::{self, BufReader, Read};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::JoinHandle;

    use flate2::Crc;

    use super::{BamError, PrefixedBgzfReader};
    use crate::BGZF_MAX_BLOCK_SIZE;

    /// Maximum `XLEN` bytes probed on block 0 before falling back to single-threaded gzip.
    const MAX_PROBE_XLEN: usize = 4096;

    /// Locate the SAMv1 §4.1 `BC` subfield (`SI1='B', SI2='C', SLEN=2`) inside an
    /// RFC 1952 `FEXTRA` payload and return its `BSIZE` (`total_block_len - 1`).
    pub(super) fn find_bgzf_bsize(extra: &[u8]) -> Option<u16> {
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

    /// Read up to `want` bytes from `reader`, retrying `Interrupted`, and append to `buf`.
    fn read_up_to<R: Read>(reader: &mut R, buf: &mut Vec<u8>, want: usize) -> io::Result<usize> {
        let start = buf.len();
        buf.resize(start + want, 0);
        let mut filled = 0usize;
        while filled < want {
            match reader.read(&mut buf[start + filled..start + want]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    buf.truncate(start + filled);
                    return Err(err);
                }
            }
        }
        buf.truncate(start + filled);
        Ok(filled)
    }

    /// Probe block 0 directly from `reader` (after `[0x1f, 0x8b, 0x08, 0x04]` was already read)
    /// to determine whether the stream begins with a valid SAMv1 §4.1 BGZF block.
    ///
    /// Always returns all bytes read (including the initial 4 bytes) so either the parallel
    /// BGZF inflater or the single-threaded `MultiGzDecoder` fallback can replay them losslessly.
    pub(super) fn probe_leading_bgzf<R: Read>(
        reader: &mut R,
        prefix: [u8; 4],
    ) -> io::Result<(Vec<u8>, bool)> {
        let mut probed = Vec::with_capacity(32);
        probed.extend_from_slice(&prefix);

        let n_hdr = read_up_to(reader, &mut probed, 8)?;
        if n_hdr < 8 {
            return Ok((probed, false));
        }
        let xlen = u16::from_le_bytes([probed[10], probed[11]]) as usize;
        if xlen == 0 || xlen > MAX_PROBE_XLEN {
            return Ok((probed, false));
        }
        let n_extra = read_up_to(reader, &mut probed, xlen)?;
        if n_extra < xlen {
            return Ok((probed, false));
        }
        let Some(bsize) = find_bgzf_bsize(&probed[12..12 + xlen]) else {
            return Ok((probed, false));
        };
        let block_len = usize::from(bsize) + 1;
        let is_valid_bgzf = block_len >= 12 + xlen + 8;
        Ok((probed, is_valid_bgzf))
    }

    struct RawBlockJob {
        block_id: u64,
        cdata_offset: usize,
        raw: Vec<u8>,
        out_buf: Vec<u8>,
    }

    struct InflatedBlock {
        block_id: u64,
        raw: Vec<u8>,
        result: Result<Vec<u8>, BamError>,
    }

    /// Read one complete SAMv1 §4.1 BGZF block frame from `reader` into `raw`.
    /// Returns `Ok(Some(cdata_offset))` for a block, `Ok(None)` on clean EOF,
    /// or `Err(BamError)` on malformed/truncated framing or underlying I/O error.
    fn read_next_bgzf_frame<R: Read>(
        reader: &mut BufReader<PrefixedBgzfReader<R>>,
        raw: &mut Vec<u8>,
    ) -> Result<Option<usize>, BamError> {
        raw.clear();
        let n_hdr = match read_up_to(reader, raw, 12) {
            Ok(n) => n,
            Err(err) => {
                if let Some(io_err) = reader.get_mut().io_error.take() {
                    return Err(BamError::Io(io_err));
                }
                return Err(BamError::Io(err));
            }
        };
        if n_hdr == 0 {
            if let Some(io_err) = reader.get_mut().io_error.take() {
                return Err(BamError::Io(io_err));
            }
            return Ok(None);
        }
        if n_hdr < 12 {
            return Err(BamError::InvalidGzip(
                "truncated BGZF block header".to_string(),
            ));
        }
        if raw[0] != 0x1f || raw[1] != 0x8b || raw[2] != 0x08 || raw[3] != 0x04 {
            return Err(BamError::InvalidGzip(
                "invalid BGZF member header (expected RFC 1952 DEFLATE with FEXTRA)".to_string(),
            ));
        }
        let xlen = u16::from_le_bytes([raw[10], raw[11]]) as usize;
        let n_extra = match read_up_to(reader, raw, xlen) {
            Ok(n) => n,
            Err(err) => {
                if let Some(io_err) = reader.get_mut().io_error.take() {
                    return Err(BamError::Io(io_err));
                }
                return Err(BamError::Io(err));
            }
        };
        if n_extra < xlen {
            return Err(BamError::InvalidGzip(
                "truncated BGZF FEXTRA header".to_string(),
            ));
        }
        let header_len = 12 + xlen;
        let Some(bsize) = find_bgzf_bsize(&raw[12..header_len]) else {
            return Err(BamError::InvalidGzip(
                "BGZF block missing SAMv1 BC subfield".to_string(),
            ));
        };
        let block_len = usize::from(bsize) + 1;
        if block_len < header_len + 8 {
            return Err(BamError::InvalidGzip(format!(
                "invalid BGZF BSIZE ({bsize}) smaller than header+trailer"
            )));
        }
        let rem = block_len - header_len;
        let n_body = match read_up_to(reader, raw, rem) {
            Ok(n) => n,
            Err(err) => {
                if let Some(io_err) = reader.get_mut().io_error.take() {
                    return Err(BamError::Io(io_err));
                }
                return Err(BamError::Io(err));
            }
        };
        if n_body < rem {
            return Err(BamError::InvalidGzip(
                "truncated BGZF block payload".to_string(),
            ));
        }
        Ok(Some(header_len))
    }

    /// Inflate a single validated BGZF block frame and verify its CRC32 and ISIZE trailer.
    fn inflate_bgzf_block(
        raw: &[u8],
        cdata_offset: usize,
        decompressor: &mut flate2::Decompress,
        out_buf: &mut Vec<u8>,
    ) -> Result<(), BamError> {
        let block_len = raw.len();
        let cdata = &raw[cdata_offset..block_len - 8];
        let expected_crc = u32::from_le_bytes([
            raw[block_len - 8],
            raw[block_len - 7],
            raw[block_len - 6],
            raw[block_len - 5],
        ]);
        let expected_isize = u32::from_le_bytes([
            raw[block_len - 4],
            raw[block_len - 3],
            raw[block_len - 2],
            raw[block_len - 1],
        ]);

        decompressor.reset(false);
        out_buf.clear();
        let target_cap = (expected_isize as usize).min(BGZF_MAX_BLOCK_SIZE);
        if out_buf.capacity() < target_cap {
            out_buf.reserve(target_cap - out_buf.capacity());
        }
        let mut consumed = 0usize;
        loop {
            if out_buf.len() >= BGZF_MAX_BLOCK_SIZE {
                return Err(BamError::InvalidGzip(
                    "BGZF block inflated beyond SAMv1 65,536-byte limit".to_string(),
                ));
            }
            if out_buf.len() == out_buf.capacity() {
                let grow = (BGZF_MAX_BLOCK_SIZE - out_buf.len()).min(8192);
                out_buf.reserve(grow);
            }
            let max_write = BGZF_MAX_BLOCK_SIZE - out_buf.len();
            let avail_cap = out_buf.capacity() - out_buf.len();
            if avail_cap > max_write {
                // Ensure decompress_vec can never inflate past BGZF_MAX_BLOCK_SIZE in one call.
                let mut tmp = [0u8; 8192];
                let tmp_len = max_write.min(tmp.len());
                let before_in = decompressor.total_in();
                let before_out = decompressor.total_out();
                let status = decompressor
                    .decompress(
                        &cdata[consumed..],
                        &mut tmp[..tmp_len],
                        flate2::FlushDecompress::Finish,
                    )
                    .map_err(|err| BamError::InvalidGzip(err.to_string()))?;
                let d_in = (decompressor.total_in() - before_in) as usize;
                let d_out = (decompressor.total_out() - before_out) as usize;
                consumed += d_in;
                out_buf.extend_from_slice(&tmp[..d_out]);
                match status {
                    flate2::Status::StreamEnd => break,
                    flate2::Status::Ok | flate2::Status::BufError => {
                        if d_in == 0 && d_out == 0 {
                            return Err(BamError::InvalidGzip(
                                "BGZF block inflated beyond SAMv1 65,536-byte limit or truncated"
                                    .to_string(),
                            ));
                        }
                    }
                }
            } else {
                let before_in = decompressor.total_in();
                let before_out = decompressor.total_out();
                let status = decompressor
                    .decompress_vec(&cdata[consumed..], out_buf, flate2::FlushDecompress::Finish)
                    .map_err(|err| BamError::InvalidGzip(err.to_string()))?;
                let d_in = (decompressor.total_in() - before_in) as usize;
                let d_out = (decompressor.total_out() - before_out) as usize;
                consumed += d_in;
                match status {
                    flate2::Status::StreamEnd => break,
                    flate2::Status::Ok | flate2::Status::BufError => {
                        if d_in == 0 && d_out == 0 {
                            return Err(BamError::InvalidGzip(
                                "BGZF block inflated beyond SAMv1 65,536-byte limit or truncated"
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
        }

        if out_buf.len() != expected_isize as usize {
            return Err(BamError::InvalidGzip(format!(
                "BGZF ISIZE mismatch (inflated {} bytes, trailer expected {expected_isize})",
                out_buf.len()
            )));
        }
        let mut crc = Crc::new();
        crc.update(out_buf);
        if crc.sum() != expected_crc {
            return Err(BamError::InvalidGzip("BGZF CRC32 mismatch".to_string()));
        }
        Ok(())
    }

    /// Deterministic multi-threaded BGZF block inflater (ADR-0006 / ADR-0017 Pillar 4).
    ///
    /// The calling thread retains sole ownership of `R` (no `Send` bound required),
    /// reads raw BGZF frames, dispatches bounded blocks (`<= 4 * threads`) to
    /// worker threads for parallel DEFLATE inflation + CRC32 verification, and
    /// delivers decompressed blocks strictly in `block_id` order (`0, 1, 2, ...`).
    pub(super) struct ParallelBgzfInflater<R: Read> {
        reader: Option<BufReader<PrefixedBgzfReader<R>>>,
        work_tx: Option<mpsc::SyncSender<RawBlockJob>>,
        out_rx: Option<mpsc::Receiver<InflatedBlock>>,
        handles: Vec<JoinHandle<()>>,
        max_in_flight: usize,
        in_flight: usize,
        next_submit_id: u64,
        next_deliver_id: u64,
        reader_eof: bool,
        reader_err: Option<BamError>,
        reorder_buf: BTreeMap<u64, Result<Vec<u8>, BamError>>,
        free_raw_bufs: Vec<Vec<u8>>,
        free_out_bufs: Vec<Vec<u8>>,
        current_block: Vec<u8>,
        current_pos: usize,
    }

    impl<R: Read> ParallelBgzfInflater<R> {
        pub(super) fn new(reader: BufReader<PrefixedBgzfReader<R>>, threads: usize) -> Self {
            let max_in_flight = threads.saturating_mul(4).max(4);
            let (work_tx, work_rx) = mpsc::sync_channel::<RawBlockJob>(max_in_flight);
            let work_rx = Arc::new(Mutex::new(work_rx));
            let (out_tx, out_rx) = mpsc::sync_channel::<InflatedBlock>(max_in_flight);

            let mut handles = Vec::with_capacity(threads);
            for _ in 0..threads {
                let rx = Arc::clone(&work_rx);
                let tx = out_tx.clone();
                handles.push(std::thread::spawn(move || {
                    let mut decompressor = flate2::Decompress::new(false);
                    loop {
                        let job = {
                            let guard = rx.lock().expect("bamio bgzf inflate queue poisoned");
                            guard.recv()
                        };
                        let Ok(mut job) = job else {
                            break;
                        };
                        let res = inflate_bgzf_block(
                            &job.raw,
                            job.cdata_offset,
                            &mut decompressor,
                            &mut job.out_buf,
                        );
                        let inflated = InflatedBlock {
                            block_id: job.block_id,
                            raw: job.raw,
                            result: res.map(|()| job.out_buf),
                        };
                        if tx.send(inflated).is_err() {
                            break;
                        }
                    }
                }));
            }

            Self {
                reader: Some(reader),
                work_tx: Some(work_tx),
                out_rx: Some(out_rx),
                handles,
                max_in_flight,
                in_flight: 0,
                next_submit_id: 0,
                next_deliver_id: 0,
                reader_eof: false,
                reader_err: None,
                reorder_buf: BTreeMap::new(),
                free_raw_bufs: Vec::with_capacity(max_in_flight),
                free_out_bufs: Vec::with_capacity(max_in_flight),
                current_block: Vec::new(),
                current_pos: 0,
            }
        }

        fn drain_ready(&mut self) {
            let Some(out_rx) = self.out_rx.as_ref() else {
                return;
            };
            while let Ok(msg) = out_rx.try_recv() {
                self.in_flight -= 1;
                if self.free_raw_bufs.len() < self.max_in_flight {
                    self.free_raw_bufs.push(msg.raw);
                }
                self.reorder_buf.insert(msg.block_id, msg.result);
            }
        }

        fn fill_pipeline(&mut self) {
            while !self.reader_eof && (self.in_flight + self.reorder_buf.len()) < self.max_in_flight
            {
                let Some(reader) = self.reader.as_mut() else {
                    self.reader_eof = true;
                    break;
                };
                let mut raw = self
                    .free_raw_bufs
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(BGZF_MAX_BLOCK_SIZE));
                match read_next_bgzf_frame(reader, &mut raw) {
                    Ok(Some(cdata_offset)) => {
                        let out_buf = self
                            .free_out_bufs
                            .pop()
                            .unwrap_or_else(|| Vec::with_capacity(BGZF_MAX_BLOCK_SIZE));
                        let job = RawBlockJob {
                            block_id: self.next_submit_id,
                            cdata_offset,
                            raw,
                            out_buf,
                        };
                        if let Some(tx) = self.work_tx.as_ref() {
                            if tx.send(job).is_ok() {
                                self.next_submit_id += 1;
                                self.in_flight += 1;
                            } else {
                                self.reader_eof = true;
                                break;
                            }
                        } else {
                            self.reader_eof = true;
                            break;
                        }
                    }
                    Ok(None) => {
                        self.reader_eof = true;
                        self.work_tx = None;
                        break;
                    }
                    Err(err) => {
                        self.reader_err = Some(err);
                        self.reader_eof = true;
                        self.work_tx = None;
                        break;
                    }
                }
            }
        }

        pub(super) fn read_bytes(&mut self, buf: &mut [u8]) -> Result<usize, BamError> {
            if buf.is_empty() {
                return Ok(0);
            }
            loop {
                if self.current_pos < self.current_block.len() {
                    let avail = self.current_block.len() - self.current_pos;
                    let n = avail.min(buf.len());
                    buf[..n].copy_from_slice(
                        &self.current_block[self.current_pos..self.current_pos + n],
                    );
                    self.current_pos += n;
                    return Ok(n);
                }

                // Recycle the exhausted current_block buffer before fetching the next one.
                if self.current_block.capacity() > 0
                    && self.free_out_bufs.len() < self.max_in_flight
                {
                    let mut old = std::mem::take(&mut self.current_block);
                    old.clear();
                    self.free_out_bufs.push(old);
                } else {
                    self.current_block.clear();
                }
                self.current_pos = 0;

                self.drain_ready();
                self.fill_pipeline();

                if let Some(outcome) = self.reorder_buf.remove(&self.next_deliver_id) {
                    self.next_deliver_id += 1;
                    let block = outcome?;
                    if block.is_empty() {
                        if self.free_out_bufs.len() < self.max_in_flight {
                            self.free_out_bufs.push(block);
                        }
                        continue;
                    }
                    self.current_block = block;
                    self.current_pos = 0;
                    continue;
                }

                if self.reader_eof && self.next_deliver_id == self.next_submit_id {
                    if let Some(err) = self.reader_err.take() {
                        return Err(err);
                    }
                    return Ok(0);
                }

                // Wait for the next completed block (`in_flight > 0` guaranteed here).
                let Some(out_rx) = self.out_rx.as_ref() else {
                    return Ok(0);
                };
                match out_rx.recv() {
                    Ok(msg) => {
                        self.in_flight -= 1;
                        if self.free_raw_bufs.len() < self.max_in_flight {
                            self.free_raw_bufs.push(msg.raw);
                        }
                        self.reorder_buf.insert(msg.block_id, msg.result);
                    }
                    Err(_) => {
                        if let Some(err) = self.reader_err.take() {
                            return Err(err);
                        }
                        return Ok(0);
                    }
                }
            }
        }

        fn shutdown(&mut self) {
            self.work_tx = None;
            self.out_rx = None;
            for handle in self.handles.drain(..) {
                let _ = handle.join();
            }
        }

        pub(super) fn into_bgzf_eof_present(mut self) -> bool {
            self.shutdown();
            self.reader
                .take()
                .map(|buffered| buffered.into_inner().has_bgzf_eof())
                .unwrap_or(false)
        }
    }

    impl<R: Read> Drop for ParallelBgzfInflater<R> {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

enum BamDecoder<R: Read> {
    Single(MultiGzDecoder<BufReader<PrefixedBgzfReader<R>>>),
    #[cfg(not(target_arch = "wasm32"))]
    Parallel(parallel::ParallelBgzfInflater<R>),
}

/// Decompressed byte-stream reader enforcing [`Limits::max_decompressed_bytes`]
/// incrementally on every chunk read from single-threaded `MultiGzDecoder` or
/// deterministic parallel BGZF inflation.
struct BamStream<R: Read> {
    decoder: BamDecoder<R>,
    decompressed_bytes: u64,
    max_decompressed_bytes: u64,
    single_buf: Vec<u8>,
    single_pos: usize,
    single_len: usize,
}

impl<R: Read> BamStream<R> {
    fn new(decoder: BamDecoder<R>, max_decompressed_bytes: u64) -> Self {
        let single_buf = match decoder {
            BamDecoder::Single(_) => vec![0u8; IO_CHUNK_BYTES],
            #[cfg(not(target_arch = "wasm32"))]
            BamDecoder::Parallel(_) => Vec::new(),
        };
        Self {
            decoder,
            decompressed_bytes: 0,
            max_decompressed_bytes,
            single_buf,
            single_pos: 0,
            single_len: 0,
        }
    }

    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, BamError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = match &mut self.decoder {
            BamDecoder::Single(decoder) => {
                if self.single_pos >= self.single_len {
                    let allowed =
                        self.max_decompressed_bytes
                            .saturating_sub(self.decompressed_bytes)
                            .saturating_add(1)
                            .min(self.single_buf.len() as u64) as usize;
                    let filled = loop {
                        match decoder.read(&mut self.single_buf[..allowed]) {
                            Ok(n) => break n,
                            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                            Err(err) => {
                                if let Some(io_err) = decoder.get_mut().get_mut().io_error.take() {
                                    return Err(BamError::Io(io_err));
                                }
                                return Err(BamError::InvalidGzip(err.to_string()));
                            }
                        }
                    };
                    if filled == 0 {
                        return Ok(0);
                    }
                    self.single_pos = 0;
                    self.single_len = filled;
                }
                let avail = self.single_len - self.single_pos;
                let take = avail.min(buf.len());
                buf[..take]
                    .copy_from_slice(&self.single_buf[self.single_pos..self.single_pos + take]);
                self.single_pos += take;
                take
            }
            #[cfg(not(target_arch = "wasm32"))]
            BamDecoder::Parallel(inflater) => inflater.read_bytes(buf)?,
        };
        if n == 0 {
            return Ok(0);
        }
        let next = self.decompressed_bytes.checked_add(n as u64).ok_or(
            BamError::DecompressedTooLarge {
                limit: self.max_decompressed_bytes,
            },
        )?;
        if next > self.max_decompressed_bytes {
            return Err(BamError::DecompressedTooLarge {
                limit: self.max_decompressed_bytes,
            });
        }
        self.decompressed_bytes = next;
        Ok(n)
    }

    /// Read exact `buf.len()` bytes; returns `Ok(None)` if filled, or `Ok(Some(n))`
    /// if EOF occurred after reading `n < buf.len()` bytes.
    fn read_exact_or_eof(&mut self, buf: &mut [u8]) -> Result<Option<usize>, BamError> {
        let mut filled = 0usize;
        while filled < buf.len() {
            let n = self.read_chunk(&mut buf[filled..])?;
            if n == 0 {
                return Ok(Some(filled));
            }
            filled += n;
        }
        Ok(None)
    }

    fn read_exact_header(&mut self, buf: &mut [u8], what: &str) -> Result<(), BamError> {
        if self.read_exact_or_eof(buf)?.is_some() {
            return Err(BamError::TruncatedBamHeader(format!(
                "unexpected EOF while reading {what}"
            )));
        }
        Ok(())
    }

    fn read_exact_record(&mut self, buf: &mut [u8], record: u64) -> Result<(), BamError> {
        if self.read_exact_or_eof(buf)?.is_some() {
            return Err(BamError::TruncatedBamRecord { record });
        }
        Ok(())
    }

    fn read_u32_header(&mut self, what: &str) -> Result<u32, BamError> {
        let mut b = [0u8; 4];
        self.read_exact_header(&mut b, what)?;
        Ok(u32::from_le_bytes(b))
    }

    fn into_bgzf_eof_present(self) -> bool {
        match self.decoder {
            BamDecoder::Single(decoder) => decoder.into_inner().into_inner().has_bgzf_eof(),
            #[cfg(not(target_arch = "wasm32"))]
            BamDecoder::Parallel(inflater) => inflater.into_bgzf_eof_present(),
        }
    }
}

/// Read up to 4 leading bytes from `reader`, handling arbitrarily small chunks.
fn read_prefix_four<R: Read>(reader: &mut R) -> io::Result<([u8; 4], usize)> {
    let mut prefix = [0u8; 4];
    let mut filled = 0usize;
    while filled < 4 {
        match reader.read(&mut prefix[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok((prefix, filled))
}

/// Stream-read exact `l_text` SAM header bytes, extracting `SO:<val>` from the
/// first `@HD\t...` line if present and optionally retaining the raw SAM header
/// bytes when `retain_text` is `true`.
fn read_sam_header_text<R: Read>(
    stream: &mut BamStream<R>,
    l_text: u32,
    retain_text: bool,
) -> Result<(Option<String>, Option<Vec<u8>>), BamError> {
    let mut remaining = u64::from(l_text);
    let mut buf = [0u8; SCRATCH_BYTES];
    let mut retained = if retain_text { Some(Vec::new()) } else { None };

    let mut at_line_start = true;
    let mut in_hd_line = false;
    let mut found_hd = false;
    let mut hd_prefix = [0u8; 4];
    let mut hd_prefix_len = 0usize;
    let mut hd_line: Vec<u8> = Vec::new();
    let mut sort_order: Option<String> = None;

    while remaining > 0 {
        let want = remaining.min(SCRATCH_BYTES as u64) as usize;
        stream.read_exact_header(&mut buf[..want], "SAM header text")?;
        remaining -= want as u64;
        if let Some(out) = retained.as_mut() {
            out.extend_from_slice(&buf[..want]);
        }

        if found_hd {
            continue;
        }

        for &b in &buf[..want] {
            if b == b'\n' {
                if in_hd_line {
                    sort_order = extract_so_token(&hd_line);
                    found_hd = true;
                    break;
                }
                at_line_start = true;
                in_hd_line = false;
                hd_prefix_len = 0;
            } else if in_hd_line {
                if hd_line.len() < MAX_HD_LINE_BYTES {
                    hd_line.push(b);
                }
            } else if at_line_start {
                if hd_prefix_len == 0 && b != b'@' {
                    at_line_start = false;
                } else {
                    hd_prefix[hd_prefix_len] = b;
                    hd_prefix_len += 1;
                    if hd_prefix_len == 4 {
                        if &hd_prefix == b"@HD\t" {
                            in_hd_line = true;
                            hd_line.clear();
                        } else {
                            at_line_start = false;
                        }
                    }
                }
            }
        }
    }

    if !found_hd && in_hd_line {
        sort_order = extract_so_token(&hd_line);
    }

    Ok((sort_order, retained))
}

fn extract_so_token(hd_rest: &[u8]) -> Option<String> {
    let trimmed = hd_rest.strip_suffix(b"\r").unwrap_or(hd_rest);
    for field in trimmed.split(|&b| b == b'\t') {
        if let Some(val) = field.strip_prefix(b"SO:") {
            if !val.is_empty() {
                if let Ok(s) = std::str::from_utf8(val) {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

/// Streaming read-only SAMv1 §4.2 binary BAM reader.
///
/// Decodes BGZF-compressed or RFC 1952 gzip-compressed BAM streams while
/// tracking the 28-byte SAMv1 §4.1.2 BGZF EOF marker and enforcing explicit
/// execution [`Limits`].
pub struct BamReader<R: Read> {
    stream: BamStream<R>,
    header: BamHeader,
    record_index: u64,
    eof_reached: bool,
}

impl<R: Read> BamReader<R> {
    /// Open a BGZF/gzip-compressed BAM stream, validate the `BAM\x01` magic,
    /// stream the SAM header text (extracting `@HD SO:` in `O(1)` memory), and
    /// load the reference sequence dictionary under `limits`.
    pub fn new(reader: R, limits: Limits) -> Result<Self, BamError> {
        Self::open_internal(reader, limits, false)
    }

    /// Open a BGZF/gzip-compressed BAM stream while retaining the raw SAM header
    /// text bytes in [`BamHeader::header_text`] (bounded by `limits.max_header_text_bytes`).
    pub fn new_with_header_text(reader: R, limits: Limits) -> Result<Self, BamError> {
        Self::open_internal(reader, limits, true)
    }

    fn open_internal(
        mut reader: R,
        limits: Limits,
        retain_header_text: bool,
    ) -> Result<Self, BamError> {
        if limits.threads == 0 {
            return Err(BamError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "threads must be >= 1",
            )));
        }

        let (prefix, filled) = read_prefix_four(&mut reader).map_err(BamError::Io)?;

        if filled == 0 {
            return Err(BamError::InvalidBamMagic(
                "input is empty; expected BGZF/gzip-compressed SAMv1 BAM stream".to_string(),
            ));
        }
        if prefix[0] == b'@' {
            return Err(BamError::InvalidBamMagic(
                "input appears to be plain-text SAM, not binary BAM".to_string(),
            ));
        }
        if filled == 4 && &prefix == b"CRAM" {
            return Err(BamError::InvalidBamMagic(
                "input appears to be CRAM, not binary BAM".to_string(),
            ));
        }
        if filled < 2 || prefix[0] != 0x1f || prefix[1] != 0x8b {
            return Err(BamError::InvalidBamMagic(
                "input does not start with gzip/BGZF magic bytes 0x1f 0x8b".to_string(),
            ));
        }
        if filled < 4 {
            return Err(BamError::InvalidGzip(
                "truncated gzip/BGZF stream (fewer than 4 bytes)".to_string(),
            ));
        }

        let decoder = {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if limits.threads > 1 && prefix[2] == 0x08 && prefix[3] == 0x04 {
                    let (probed, is_bgzf) =
                        parallel::probe_leading_bgzf(&mut reader, prefix).map_err(BamError::Io)?;
                    let prefixed = PrefixedBgzfReader::new(reader, probed);
                    let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, prefixed);
                    if is_bgzf {
                        BamDecoder::Parallel(parallel::ParallelBgzfInflater::new(
                            buffered,
                            limits.threads,
                        ))
                    } else {
                        BamDecoder::Single(MultiGzDecoder::new(buffered))
                    }
                } else {
                    let prefixed = PrefixedBgzfReader::new(reader, prefix[..filled].to_vec());
                    let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, prefixed);
                    BamDecoder::Single(MultiGzDecoder::new(buffered))
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let prefixed = PrefixedBgzfReader::new(reader, prefix[..filled].to_vec());
                let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, prefixed);
                BamDecoder::Single(MultiGzDecoder::new(buffered))
            }
        };

        let mut stream = BamStream::new(decoder, limits.max_decompressed_bytes);

        // 1. Exact 4-byte BAM magic: b"BAM\x01".
        let mut magic = [0u8; 4];
        if stream.read_exact_or_eof(&mut magic)?.is_some() {
            return Err(BamError::InvalidBamMagic(
                "decompressed stream shorter than 4-byte BAM\\x01 magic".to_string(),
            ));
        }
        if &magic != b"BAM\x01" {
            if magic[0] == b'@' {
                return Err(BamError::InvalidBamMagic(
                    "decompressed stream appears to be plain-text SAM, not binary BAM".to_string(),
                ));
            }
            return Err(BamError::InvalidBamMagic(
                "decompressed stream does not start with SAMv1 magic BAM\\x01".to_string(),
            ));
        }

        // 2. SAM header text (`l_text: u32`).
        let l_text = stream.read_u32_header("l_text")?;
        if u64::from(l_text) > limits.max_header_text_bytes as u64 {
            return Err(BamError::HeaderTextTooLarge {
                limit: limits.max_header_text_bytes,
            });
        }
        let (sort_order, header_text) =
            read_sam_header_text(&mut stream, l_text, retain_header_text)?;

        // 3. Reference sequence dictionary (`n_ref: u32`).
        let n_ref = stream.read_u32_header("n_ref")?;
        if n_ref > limits.max_references {
            return Err(BamError::TooManyReferences {
                limit: limits.max_references,
            });
        }
        let mut references = Vec::with_capacity((n_ref as usize).min(4096));
        let mut name_buf = Vec::new();
        for _ in 0..n_ref {
            let l_name = stream.read_u32_header("reference l_name")?;
            if l_name < 2 {
                return Err(BamError::InvalidRefName(
                    "reference sequence name length must be >= 2 (including NUL terminator)"
                        .to_string(),
                ));
            }
            if u64::from(l_name) > limits.max_ref_name_bytes as u64 {
                return Err(BamError::RefNameTooLong {
                    limit: limits.max_ref_name_bytes,
                });
            }
            // Read reference name incrementally to guard against lying lengths on truncated input.
            name_buf.clear();
            let mut rem = l_name as usize;
            while rem > 0 {
                let step = rem.min(RECORD_GROW_CHUNK_BYTES);
                let start = name_buf.len();
                name_buf.resize(start + step, 0);
                stream.read_exact_header(&mut name_buf[start..start + step], "reference name")?;
                rem -= step;
            }
            if name_buf[name_buf.len() - 1] != 0 {
                return Err(BamError::InvalidRefName(
                    "reference sequence name is missing trailing NUL byte".to_string(),
                ));
            }
            let raw_name = &name_buf[..name_buf.len() - 1];
            if raw_name.contains(&0) {
                return Err(BamError::InvalidRefName(
                    "reference sequence name contains interior NUL byte".to_string(),
                ));
            }
            let name = std::str::from_utf8(raw_name)
                .map_err(|_| {
                    BamError::InvalidRefName(
                        "reference sequence name is not valid UTF-8".to_string(),
                    )
                })?
                .to_string();
            let l_ref = stream.read_u32_header("reference l_ref")?;
            references.push(ReferenceSeq {
                name,
                length: l_ref,
            });
        }

        let header = BamHeader {
            references,
            header_text_bytes: u64::from(l_text),
            sort_order,
            header_text,
        };

        Ok(Self {
            stream,
            header,
            record_index: 0,
            eof_reached: false,
        })
    }

    /// Parsed BAM header metadata and reference sequence dictionary.
    #[inline]
    pub fn header(&self) -> &BamHeader {
        &self.header
    }

    /// Read and validate the next BAM alignment record into the reusable `buf`.
    ///
    /// Returns `Ok(true)` if a record was populated into `buf`, or `Ok(false)`
    /// upon clean EOF at a record boundary.
    pub fn next_record(&mut self, buf: &mut BamRecordBuf) -> Result<bool, BamError> {
        if self.eof_reached {
            return Ok(false);
        }

        let record_index = self.record_index;
        let mut block_size_bytes = [0u8; 4];
        match self.stream.read_exact_or_eof(&mut block_size_bytes)? {
            Some(0) => {
                self.eof_reached = true;
                return Ok(false);
            }
            Some(_) => {
                return Err(BamError::TruncatedBamRecord {
                    record: record_index,
                });
            }
            None => {}
        }

        let block_size = u32::from_le_bytes(block_size_bytes);
        if block_size < 32 {
            return Err(BamError::InvalidRecordFraming {
                record: record_index,
                message: format!("block_size ({block_size}) is smaller than fixed 32-byte header"),
            });
        }

        let mut hdr = [0u8; 32];
        self.stream.read_exact_record(&mut hdr, record_index)?;

        let ref_id = i32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let pos = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let l_read_name = hdr[8];
        let mapq = hdr[9];
        let bin = u16::from_le_bytes([hdr[10], hdr[11]]);
        let n_cigar_op = u16::from_le_bytes([hdr[12], hdr[13]]);
        let flag = u16::from_le_bytes([hdr[14], hdr[15]]);
        let l_seq = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
        let next_ref_id = i32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
        let next_pos = i32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
        let tlen = i32::from_le_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);

        let n_ref = self.header.references.len() as u32;
        let n_ref_i64 = i64::from(n_ref);
        if ref_id < -1 || i64::from(ref_id) >= n_ref_i64 {
            return Err(BamError::InvalidRefId {
                record: record_index,
                field: "ref_id",
                value: ref_id,
                reference_count: n_ref,
            });
        }
        if next_ref_id < -1 || i64::from(next_ref_id) >= n_ref_i64 {
            return Err(BamError::InvalidRefId {
                record: record_index,
                field: "next_ref_id",
                value: next_ref_id,
                reference_count: n_ref,
            });
        }
        if l_read_name == 0 {
            return Err(BamError::InvalidReadName {
                record: record_index,
                message: "l_read_name must be >= 1".to_string(),
            });
        }

        let l_read_name_u64 = u64::from(l_read_name);
        let cigar_bytes = u64::from(n_cigar_op) * 4;
        let l_seq_u64 = u64::from(l_seq);
        let seq_bytes = l_seq_u64.div_ceil(2);
        let qual_bytes = l_seq_u64;
        let min_block_size = 32u64
            .checked_add(l_read_name_u64)
            .and_then(|v| v.checked_add(cigar_bytes))
            .and_then(|v| v.checked_add(seq_bytes))
            .and_then(|v| v.checked_add(qual_bytes))
            .ok_or_else(|| BamError::InvalidRecordFraming {
                record: record_index,
                message: "variable section sizes overflowed u64".to_string(),
            })?;
        let block_size_u64 = u64::from(block_size);
        if min_block_size > block_size_u64 {
            return Err(BamError::InvalidRecordFraming {
                record: record_index,
                message: "variable sections exceed block_size".to_string(),
            });
        }
        let aux_bytes = block_size_u64 - min_block_size;

        // Read & validate NUL-terminated read name (never echoed in errors).
        let rn_len = usize::from(l_read_name);
        self.stream
            .read_exact_record(&mut buf.read_name[..rn_len], record_index)?;
        if buf.read_name[rn_len - 1] != 0 {
            return Err(BamError::InvalidReadName {
                record: record_index,
                message: "read name is missing trailing NUL byte".to_string(),
            });
        }

        // Read & validate inline CIGAR words in bounded chunks (reusing buf.cigar capacity).
        buf.cigar.clear();
        let mut cigar_rem = usize::from(n_cigar_op);
        let mut cigar_chunk = [0u8; 1024]; // 256 u32 words per chunk
        while cigar_rem > 0 {
            let batch = cigar_rem.min(256);
            let byte_len = batch * 4;
            self.stream
                .read_exact_record(&mut cigar_chunk[..byte_len], record_index)?;
            let (chunks, _) = cigar_chunk[..byte_len].as_chunks::<4>();
            for &chunk in chunks {
                let word = u32::from_le_bytes(chunk);
                let op = word & 0xF;
                if op > 8 {
                    return Err(BamError::InvalidCigarOp {
                        record: record_index,
                        op,
                    });
                }
                buf.cigar.push(word);
            }
            cigar_rem -= batch;
        }

        // Read SEQ + QUAL + AUX into reusable buf.data incrementally in bounded chunks.
        let tail_total = seq_bytes
            .checked_add(qual_bytes)
            .and_then(|v| v.checked_add(aux_bytes))
            .ok_or(BamError::Overflow)?;
        let seq_len_usize = usize::try_from(seq_bytes).map_err(|_| BamError::Overflow)?;
        let qual_len_usize = usize::try_from(qual_bytes).map_err(|_| BamError::Overflow)?;
        let aux_offset = seq_len_usize
            .checked_add(qual_len_usize)
            .ok_or(BamError::Overflow)?;

        buf.data.clear();
        let mut tail_rem = tail_total;
        while tail_rem > 0 {
            let step = tail_rem.min(RECORD_GROW_CHUNK_BYTES as u64) as usize;
            let start = buf.data.len();
            let end = start.checked_add(step).ok_or(BamError::Overflow)?;
            buf.data.resize(end, 0);
            self.stream
                .read_exact_record(&mut buf.data[start..end], record_index)?;
            tail_rem -= step as u64;
        }

        buf.record_index = record_index;
        buf.ref_id = ref_id;
        buf.pos = pos;
        buf.l_read_name = l_read_name;
        buf.mapq = mapq;
        buf.bin = bin;
        buf.flag = flag;
        buf.l_seq = l_seq;
        buf.next_ref_id = next_ref_id;
        buf.next_pos = next_pos;
        buf.tlen = tlen;
        buf.qual_offset = seq_len_usize;
        buf.aux_offset = aux_offset;

        self.record_index = record_index.checked_add(1).ok_or(BamError::Overflow)?;
        Ok(true)
    }

    /// Finish reading any remaining trailing BGZF EOF bytes, returning whether
    /// the exact 28-byte SAMv1 §4.1.2 BGZF EOF block was present.
    ///
    /// Returns `Err(BamError::MissingBgzfEof)` if `require_bgzf_eof` is `true`
    /// and the trailing 28-byte BGZF EOF marker was absent.
    pub fn finish(mut self, require_bgzf_eof: bool) -> Result<bool, BamError> {
        if !self.eof_reached {
            let mut scratch = [0u8; 1024];
            while self.stream.read_chunk(&mut scratch)? > 0 {}
            self.eof_reached = true;
        }
        let bgzf_eof_present = self.stream.into_bgzf_eof_present();
        if require_bgzf_eof && !bgzf_eof_present {
            return Err(BamError::MissingBgzfEof);
        }
        Ok(bgzf_eof_present)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{reg2bin, BamRecordWriteRef, BamWriter};

    #[test]
    fn prefixed_bgzf_reader_tracks_rolling_window_across_arbitrary_chunks() {
        let mut payload = vec![0xAAu8; 50];
        payload.extend_from_slice(&BGZF_EOF_BLOCK);

        for chunk_size in [1usize, 3, 7, 13, 28, 29, 64, 256] {
            let mut slice = payload.as_slice();
            let (prefix, filled) = read_prefix_four(&mut slice).unwrap();
            let mut reader = PrefixedBgzfReader::new(slice, prefix[..filled].to_vec());
            let mut buf = vec![0u8; chunk_size];
            let mut replayed = Vec::new();
            loop {
                let n = reader.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                replayed.extend_from_slice(&buf[..n]);
            }
            assert_eq!(
                replayed, payload,
                "replay mismatch for chunk_size={chunk_size}"
            );
            assert!(reader.has_bgzf_eof(), "failed for chunk_size={chunk_size}");
        }

        let mut short_slice = &BGZF_EOF_BLOCK[..27];
        let (prefix, filled) = read_prefix_four(&mut short_slice).unwrap();
        let mut short_reader = PrefixedBgzfReader::new(short_slice, prefix[..filled].to_vec());
        let mut buf = [0u8; 64];
        while short_reader.read(&mut buf).unwrap() > 0 {}
        assert!(!short_reader.has_bgzf_eof());
    }

    fn build_multi_block_bam(record_count: usize) -> Vec<u8> {
        let header_text = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000000\n";
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 1_000_000,
        }];
        let mut writer = BamWriter::new(Vec::new(), header_text, &refs, 1).unwrap();
        let cigar = [100u32 << 4]; // 100M
        let mut seq_packed = [0u8; 50];
        let mut qual = [35u8; 100];
        for i in 0..record_count {
            for (k, b) in seq_packed.iter_mut().enumerate() {
                let n1 = ((i + k) & 0x3) as u8;
                let n2 = ((i + k + 1) & 0x3) as u8;
                let map = [1u8, 2, 4, 8];
                *b = (map[n1 as usize] << 4) | map[n2 as usize];
            }
            qual[0] = 20 + (i % 20) as u8;
            let qname = format!("read_{i:06}");
            let pos = (i * 10) as i32;
            writer
                .write_record_parts(&BamRecordWriteRef {
                    ref_id: 0,
                    pos,
                    mapq: 60,
                    bin: reg2bin(pos, pos + 100),
                    flag: 99,
                    next_ref_id: 0,
                    next_pos: pos + 150,
                    tlen: 250,
                    read_name: qname.as_bytes(),
                    cigar: &cigar,
                    l_seq: 100,
                    seq_packed: &seq_packed,
                    qual: &qual,
                    aux: b"NMc\x00",
                })
                .unwrap();
        }
        writer.finish().unwrap()
    }

    #[test]
    fn parallel_bgzf_reader_matches_single_thread_across_thread_counts_and_errors() {
        // ~2000 records * ~200 bytes = ~400 KiB uncompressed -> 7+ BGZF blocks.
        let bam = build_multi_block_bam(2000);

        type CollectedBam = (BamHeader, Vec<(i32, Vec<u8>)>, bool);
        let collect_all = |bytes: &[u8], limits: Limits| -> Result<CollectedBam, BamError> {
            let mut reader = BamReader::new_with_header_text(bytes, limits)?;
            let hdr = reader.header().clone();
            let mut rec = BamRecordBuf::new();
            let mut out = Vec::new();
            while reader.next_record(&mut rec)? {
                out.push((rec.pos(), rec.read_name_bytes().to_vec()));
            }
            let eof = reader.finish(true)?;
            Ok((hdr, out, eof))
        };

        let baseline = collect_all(&bam, Limits::default().with_threads(1)).unwrap();
        assert_eq!(baseline.1.len(), 2000);
        assert!(baseline.2);

        for threads in [2usize, 4, 8] {
            let got = collect_all(&bam, Limits::default().with_threads(threads)).unwrap();
            assert_eq!(got, baseline, "1T != {threads}T mismatch");
        }

        // Plain non-BGZF RFC 1952 gzip BAM falls back cleanly to single-threaded decoder.
        let mut plain_bam = Vec::new();
        {
            let mut dec = flate2::read::MultiGzDecoder::new(bam.as_slice());
            dec.read_to_end(&mut plain_bam).unwrap();
        }
        let mut plain_gz = Vec::new();
        {
            use std::io::Write;
            let mut enc = flate2::write::GzEncoder::new(&mut plain_gz, flate2::Compression::fast());
            enc.write_all(&plain_bam).unwrap();
            enc.finish().unwrap();
        }
        let mut r_gz =
            BamReader::new_with_header_text(plain_gz.as_slice(), Limits::default().with_threads(4))
                .unwrap();
        let mut rec = BamRecordBuf::new();
        let mut count = 0usize;
        while r_gz.next_record(&mut rec).unwrap() {
            count += 1;
        }
        assert_eq!(count, 2000);
        assert!(!r_gz.finish(false).unwrap());

        // Corrupt CRC in a mid-stream BGZF block fails identically with InvalidGzip.
        let mut bad_crc = bam.clone();
        let b0_len = usize::from(u16::from_le_bytes([bad_crc[16], bad_crc[17]])) + 1;
        let b1_len = usize::from(u16::from_le_bytes([
            bad_crc[b0_len + 16],
            bad_crc[b0_len + 17],
        ])) + 1;
        bad_crc[b0_len + b1_len - 6] ^= 0xFF;
        let err_1t = collect_all(&bad_crc, Limits::default().with_threads(1)).unwrap_err();
        let err_4t = collect_all(&bad_crc, Limits::default().with_threads(4)).unwrap_err();
        assert_eq!(err_1t.kind_name(), "invalid_gzip");
        assert_eq!(err_4t.kind_name(), "invalid_gzip");

        // Truncated stream fails identically with InvalidGzip.
        let truncated = &bam[..bam.len() - 40];
        let trunc_1t = collect_all(truncated, Limits::default().with_threads(1)).unwrap_err();
        let trunc_4t = collect_all(truncated, Limits::default().with_threads(4)).unwrap_err();
        assert_eq!(trunc_1t.kind_name(), trunc_4t.kind_name());

        // Decompression limit fails identically with DecompressedTooLarge.
        let lim_1t = collect_all(&bam, Limits::new(50_000).with_threads(1)).unwrap_err();
        let lim_4t = collect_all(&bam, Limits::new(50_000).with_threads(4)).unwrap_err();
        assert_eq!(lim_1t.kind_name(), "decompressed_too_large");
        assert_eq!(lim_4t.kind_name(), "decompressed_too_large");

        // Early drop joins worker threads cleanly without hanging.
        {
            let mut reader =
                BamReader::new(bam.as_slice(), Limits::default().with_threads(4)).unwrap();
            let mut rec = BamRecordBuf::new();
            assert!(reader.next_record(&mut rec).unwrap());
        }

        // threads == 0 rejected cleanly.
        assert!(BamReader::new(bam.as_slice(), Limits::default().with_threads(0)).is_err());
    }
}
