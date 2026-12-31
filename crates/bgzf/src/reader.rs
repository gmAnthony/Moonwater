//! Streaming BGZF/gzip reader with rolling 28-byte SAMv1 §4.1.2 EOF marker
//! detection and optional deterministic parallel BGZF block inflation on native targets.
//!
//! When a stream starts with a valid SAMv1 §4.1 BGZF block header, both single-threaded
//! (`threads == 1` / `wasm32`) and multi-threaded (`threads > 1` on native) modes execute
//! the exact same BGZF frame parser and CRC32/ISIZE verifier so `1T`, `NT`, and `wasm32`
//! agree identically on both valid and malformed BGZF inputs (Constitution Article 5).
//! Non-BGZF plain RFC 1952 gzip streams fall back uniformly to `MultiGzDecoder`.

use std::io::{self, BufReader, Read};

use flate2::bufread::MultiGzDecoder;
use flate2::Crc;

use crate::block::find_bgzf_bsize;
use crate::{BgzfError, BGZF_EOF_BLOCK, BGZF_MAX_BLOCK_SIZE};

/// Streaming I/O buffer size (64 KiB).
const IO_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum `XLEN` bytes probed on block 0 before falling back to single-threaded gzip.
const MAX_PROBE_XLEN: usize = 4096;

/// Wrapper around the raw compressed input stream that replays any validated
/// leading prefix bytes, maintains a fixed 28-byte rolling tail window for
/// SAMv1 §4.1.2 BGZF EOF marker detection, and captures genuine underlying I/O errors.
pub struct PrefixedBgzfReader<R> {
    prefix: Vec<u8>,
    prefix_pos: usize,
    inner: R,
    tail: [u8; 28],
    tail_len: usize,
    io_error: Option<io::Error>,
}

impl<R: Read> PrefixedBgzfReader<R> {
    /// Wrap `inner` with an already-read `prefix`, seeding the 28-byte rolling EOF window.
    pub fn new(inner: R, prefix: Vec<u8>) -> Self {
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

    /// Returns `true` if the last 28 raw bytes read matched [`BGZF_EOF_BLOCK`].
    pub fn has_bgzf_eof(&self) -> bool {
        self.tail_len == 28 && self.tail == BGZF_EOF_BLOCK
    }

    /// Take any underlying I/O error captured during a read from `inner`.
    pub fn take_io_error(&mut self) -> Option<io::Error> {
        self.io_error.take()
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
/// Always returns all bytes read (including the initial 4 bytes) so either the BGZF
/// block inflater or the plain `MultiGzDecoder` fallback can replay them losslessly.
pub fn probe_leading_bgzf<R: Read>(reader: &mut R, prefix: [u8; 4]) -> io::Result<(Vec<u8>, bool)> {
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
    if find_bgzf_bsize(&probed[12..12 + xlen]).is_none() {
        return Ok((probed, false));
    }
    Ok((probed, true))
}

fn read_next_bgzf_frame<R: Read>(
    reader: &mut BufReader<PrefixedBgzfReader<R>>,
    raw: &mut Vec<u8>,
) -> Result<Option<usize>, BgzfError> {
    raw.clear();
    let n_hdr = match read_up_to(reader, raw, 12) {
        Ok(n) => n,
        Err(err) => {
            if let Some(io_err) = reader.get_mut().take_io_error() {
                return Err(BgzfError::Io(io_err));
            }
            return Err(BgzfError::Io(err));
        }
    };
    if n_hdr == 0 {
        if let Some(io_err) = reader.get_mut().take_io_error() {
            return Err(BgzfError::Io(io_err));
        }
        return Ok(None);
    }
    if n_hdr < 12 {
        return Err(BgzfError::InvalidGzip(
            "truncated BGZF block header".to_string(),
        ));
    }
    let flg = raw[3];
    if raw[0] != 0x1f || raw[1] != 0x8b || raw[2] != 0x08 || (flg & 0xe0) != 0 || (flg & 0x04) == 0
    {
        return Err(BgzfError::InvalidGzip(
            "invalid BGZF member header (expected RFC 1952 DEFLATE with FEXTRA)".to_string(),
        ));
    }
    let xlen = u16::from_le_bytes([raw[10], raw[11]]) as usize;
    let n_extra = match read_up_to(reader, raw, xlen) {
        Ok(n) => n,
        Err(err) => {
            if let Some(io_err) = reader.get_mut().take_io_error() {
                return Err(BgzfError::Io(io_err));
            }
            return Err(BgzfError::Io(err));
        }
    };
    if n_extra < xlen {
        return Err(BgzfError::InvalidGzip(
            "truncated BGZF FEXTRA header".to_string(),
        ));
    }
    let header_len = 12 + xlen;
    let Some(bsize) = find_bgzf_bsize(&raw[12..header_len]) else {
        return Err(BgzfError::InvalidGzip(
            "BGZF block missing SAMv1 BC subfield".to_string(),
        ));
    };
    let block_len = usize::from(bsize) + 1;
    if block_len < header_len + 8 {
        return Err(BgzfError::InvalidGzip(format!(
            "invalid BGZF BSIZE ({bsize}) smaller than header+trailer"
        )));
    }
    let rem = block_len - header_len;
    let n_body = match read_up_to(reader, raw, rem) {
        Ok(n) => n,
        Err(err) => {
            if let Some(io_err) = reader.get_mut().take_io_error() {
                return Err(BgzfError::Io(io_err));
            }
            return Err(BgzfError::Io(err));
        }
    };
    if n_body < rem {
        return Err(BgzfError::InvalidGzip(
            "truncated BGZF block payload".to_string(),
        ));
    }
    let trailer_start = block_len - 8;
    let mut cdata_start = header_len;
    if (flg & 0x08) != 0 {
        let Some(rel) = raw[cdata_start..trailer_start].iter().position(|&b| b == 0) else {
            return Err(BgzfError::InvalidGzip(
                "unterminated FNAME in BGZF header".to_string(),
            ));
        };
        cdata_start += rel + 1;
    }
    if (flg & 0x10) != 0 {
        let Some(rel) = raw[cdata_start..trailer_start].iter().position(|&b| b == 0) else {
            return Err(BgzfError::InvalidGzip(
                "unterminated FCOMMENT in BGZF header".to_string(),
            ));
        };
        cdata_start += rel + 1;
    }
    if (flg & 0x02) != 0 {
        if cdata_start + 2 > trailer_start {
            return Err(BgzfError::InvalidGzip(
                "truncated FHCRC in BGZF header".to_string(),
            ));
        }
        cdata_start += 2;
    }
    if cdata_start > trailer_start {
        return Err(BgzfError::InvalidGzip(
            "BGZF header exceeds block payload bounds".to_string(),
        ));
    }
    Ok(Some(cdata_start))
}

fn inflate_frame_reusable(
    raw: &[u8],
    cdata_offset: usize,
    decompressor: &mut flate2::Decompress,
    out_buf: &mut Vec<u8>,
) -> Result<(), BgzfError> {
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
            return Err(BgzfError::InvalidGzip(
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
                .map_err(|err| BgzfError::InvalidGzip(err.to_string()))?;
            let d_in = (decompressor.total_in() - before_in) as usize;
            let d_out = (decompressor.total_out() - before_out) as usize;
            consumed += d_in;
            out_buf.extend_from_slice(&tmp[..d_out]);
            match status {
                flate2::Status::StreamEnd => break,
                flate2::Status::Ok | flate2::Status::BufError => {
                    if d_in == 0 && d_out == 0 {
                        return Err(BgzfError::InvalidGzip(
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
                .map_err(|err| BgzfError::InvalidGzip(err.to_string()))?;
            let d_in = (decompressor.total_in() - before_in) as usize;
            let d_out = (decompressor.total_out() - before_out) as usize;
            consumed += d_in;
            match status {
                flate2::Status::StreamEnd => break,
                flate2::Status::Ok | flate2::Status::BufError => {
                    if d_in == 0 && d_out == 0 {
                        return Err(BgzfError::InvalidGzip(
                            "BGZF block inflated beyond SAMv1 65,536-byte limit or truncated"
                                .to_string(),
                        ));
                    }
                }
            }
        }
    }

    if consumed != cdata.len() {
        return Err(BgzfError::InvalidGzip(
            "trailing bytes after DEFLATE stream inside BGZF block".to_string(),
        ));
    }
    if out_buf.len() != expected_isize as usize {
        return Err(BgzfError::InvalidGzip(format!(
            "BGZF ISIZE mismatch (inflated {} bytes, trailer expected {expected_isize})",
            out_buf.len()
        )));
    }
    let mut crc = Crc::new();
    crc.update(out_buf);
    if crc.sum() != expected_crc {
        return Err(BgzfError::InvalidGzip("BGZF CRC32 mismatch".to_string()));
    }
    Ok(())
}

/// Single-threaded BGZF block inflater sharing exact framing, CRC32, and ISIZE
/// validation with the parallel inflater so `1T`, `NT`, and `wasm32` behave identically.
struct SingleBgzfInflater<R: Read> {
    reader: BufReader<PrefixedBgzfReader<R>>,
    decompressor: flate2::Decompress,
    raw_buf: Vec<u8>,
    current_block: Vec<u8>,
    current_pos: usize,
    eof: bool,
}

impl<R: Read> SingleBgzfInflater<R> {
    fn new(reader: BufReader<PrefixedBgzfReader<R>>) -> Self {
        Self {
            reader,
            decompressor: flate2::Decompress::new(false),
            raw_buf: Vec::with_capacity(BGZF_MAX_BLOCK_SIZE),
            current_block: Vec::with_capacity(BGZF_MAX_BLOCK_SIZE),
            current_pos: 0,
            eof: false,
        }
    }

    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<usize, BgzfError> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.current_pos < self.current_block.len() {
                let avail = self.current_block.len() - self.current_pos;
                let n = avail.min(buf.len());
                buf[..n]
                    .copy_from_slice(&self.current_block[self.current_pos..self.current_pos + n]);
                self.current_pos += n;
                return Ok(n);
            }
            if self.eof {
                return Ok(0);
            }
            self.current_block.clear();
            self.current_pos = 0;
            match read_next_bgzf_frame(&mut self.reader, &mut self.raw_buf)? {
                Some(cdata_offset) => {
                    inflate_frame_reusable(
                        &self.raw_buf,
                        cdata_offset,
                        &mut self.decompressor,
                        &mut self.current_block,
                    )?;
                }
                None => {
                    self.eof = true;
                    return Ok(0);
                }
            }
        }
    }

    #[inline]
    fn try_take_buffered(&mut self, len: usize) -> Option<&[u8]> {
        if self.current_pos.saturating_add(len) <= self.current_block.len() {
            let start = self.current_pos;
            self.current_pos += len;
            Some(&self.current_block[start..start + len])
        } else {
            None
        }
    }

    fn into_bgzf_eof_present(self) -> bool {
        self.reader.into_inner().has_bgzf_eof()
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod parallel {
    use std::collections::BTreeMap;
    use std::io::{BufReader, Read};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::JoinHandle;

    use super::{inflate_frame_reusable, read_next_bgzf_frame, PrefixedBgzfReader};
    use crate::{BgzfError, BGZF_MAX_BLOCK_SIZE};

    struct RawBlockJob {
        block_id: u64,
        cdata_offset: usize,
        raw: Vec<u8>,
        out_buf: Vec<u8>,
    }

    struct InflatedBlock {
        block_id: u64,
        raw: Vec<u8>,
        result: Result<Vec<u8>, BgzfError>,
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
        reader_err: Option<BgzfError>,
        reorder_buf: BTreeMap<u64, Result<Vec<u8>, BgzfError>>,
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
                            let guard = rx.lock().expect("bgzf inflate queue poisoned");
                            guard.recv()
                        };
                        let Ok(mut job) = job else {
                            break;
                        };
                        let res = inflate_frame_reusable(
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

        pub(super) fn read_bytes(&mut self, buf: &mut [u8]) -> Result<usize, BgzfError> {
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

enum DecoderBackend<R: Read> {
    PlainGzip(MultiGzDecoder<BufReader<PrefixedBgzfReader<R>>>),
    SingleBgzf(SingleBgzfInflater<R>),
    #[cfg(not(target_arch = "wasm32"))]
    ParallelBgzf(parallel::ParallelBgzfInflater<R>),
}

/// Streaming BGZF/gzip byte-stream decoder supporting plain RFC 1952 gzip,
/// single-threaded BGZF block inflation, and deterministic multi-threaded BGZF
/// block inflation with identical framing and error semantics across `1T`, `NT`, and `wasm32`.
pub struct BgzfStreamDecoder<R: Read> {
    backend: DecoderBackend<R>,
    single_buf: Vec<u8>,
    single_pos: usize,
    single_len: usize,
}

impl<R: Read> BgzfStreamDecoder<R> {
    /// Open a BGZF/gzip decoder from an already-read 4-byte gzip prefix.
    ///
    /// Probes the leading header to detect SAMv1 §4.1 BGZF vs. plain RFC 1952 gzip:
    /// - Valid BGZF streams use the strict BGZF block inflater (`SingleBgzfInflater` for
    ///   `threads == 1` or `wasm32`, `ParallelBgzfInflater` for `threads > 1` on native).
    /// - Plain RFC 1952 gzip streams use `MultiGzDecoder` uniformly regardless of `threads`.
    pub fn from_prefix(mut inner: R, prefix: [u8; 4], threads: usize) -> io::Result<Self> {
        if threads == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "threads must be >= 1",
            ));
        }

        let backend = if prefix[2] == 0x08 && (prefix[3] & 0x04) != 0 && (prefix[3] & 0xe0) == 0 {
            let (probed, is_bgzf) = probe_leading_bgzf(&mut inner, prefix)?;
            let prefixed = PrefixedBgzfReader::new(inner, probed);
            let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, prefixed);
            if is_bgzf {
                #[cfg(not(target_arch = "wasm32"))]
                if threads > 1 {
                    DecoderBackend::ParallelBgzf(parallel::ParallelBgzfInflater::new(
                        buffered, threads,
                    ))
                } else {
                    DecoderBackend::SingleBgzf(SingleBgzfInflater::new(buffered))
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = threads;
                    DecoderBackend::SingleBgzf(SingleBgzfInflater::new(buffered))
                }
            } else {
                DecoderBackend::PlainGzip(MultiGzDecoder::new(buffered))
            }
        } else {
            let prefixed = PrefixedBgzfReader::new(inner, prefix.to_vec());
            let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, prefixed);
            DecoderBackend::PlainGzip(MultiGzDecoder::new(buffered))
        };

        let single_buf = match backend {
            DecoderBackend::PlainGzip(_) => vec![0u8; IO_CHUNK_BYTES],
            DecoderBackend::SingleBgzf(_) => Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::ParallelBgzf(_) => Vec::new(),
        };

        Ok(Self {
            backend,
            single_buf,
            single_pos: 0,
            single_len: 0,
        })
    }

    /// Open a single-threaded plain-gzip decoder from an arbitrary-length validated prefix.
    pub fn single_from_prefix_vec(inner: R, prefix: Vec<u8>) -> Self {
        let prefixed = PrefixedBgzfReader::new(inner, prefix);
        let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, prefixed);
        Self {
            backend: DecoderBackend::PlainGzip(MultiGzDecoder::new(buffered)),
            single_buf: vec![0u8; IO_CHUNK_BYTES],
            single_pos: 0,
            single_len: 0,
        }
    }

    /// Read decompressed bytes into `buf`, capping plain-gzip refill reads
    /// to `max_refill` bytes so callers can enforce incremental decompression-bomb
    /// limits without over-reading past their budget.
    pub fn read_decompressed(
        &mut self,
        buf: &mut [u8],
        max_refill: usize,
    ) -> Result<usize, BgzfError> {
        if buf.is_empty() {
            return Ok(0);
        }
        match &mut self.backend {
            DecoderBackend::PlainGzip(decoder) => {
                if self.single_pos >= self.single_len {
                    let allowed = max_refill.clamp(1, self.single_buf.len());
                    let filled = loop {
                        match decoder.read(&mut self.single_buf[..allowed]) {
                            Ok(n) => break n,
                            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                            Err(err) => {
                                if let Some(io_err) = decoder.get_mut().get_mut().take_io_error() {
                                    return Err(BgzfError::Io(io_err));
                                }
                                return Err(BgzfError::InvalidGzip(err.to_string()));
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
                Ok(take)
            }
            DecoderBackend::SingleBgzf(inflater) => inflater.read_bytes(buf),
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::ParallelBgzf(inflater) => inflater.read_bytes(buf),
        }
    }

    /// Fast path: if `len` already-inflated bytes are immediately available in the
    /// single-threaded read buffer, advance past them and return the borrowed slice.
    #[inline]
    pub fn try_take_buffered(&mut self, len: usize) -> Option<&[u8]> {
        match &mut self.backend {
            DecoderBackend::PlainGzip(_) => {
                if self.single_pos.saturating_add(len) <= self.single_len {
                    let start = self.single_pos;
                    self.single_pos += len;
                    Some(&self.single_buf[start..start + len])
                } else {
                    None
                }
            }
            DecoderBackend::SingleBgzf(inflater) => inflater.try_take_buffered(len),
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::ParallelBgzf(_) => None,
        }
    }

    /// Consume the decoder and report whether the raw compressed stream ended
    /// with the canonical 28-byte SAMv1 §4.1.2 [`BGZF_EOF_BLOCK`].
    pub fn into_bgzf_eof_present(self) -> bool {
        match self.backend {
            DecoderBackend::PlainGzip(decoder) => decoder.into_inner().into_inner().has_bgzf_eof(),
            DecoderBackend::SingleBgzf(inflater) => inflater.into_bgzf_eof_present(),
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::ParallelBgzf(inflater) => inflater.into_bgzf_eof_present(),
        }
    }
}
