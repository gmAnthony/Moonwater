//! Streaming BGZF/gzip GA4GH BCFv2.2 binary reader with rolling 28-byte BGZF EOF
//! verification, incremental decompression-bomb limits, and optional deterministic
//! multi-threaded BGZF block inflation (`Limits::threads` on native).

use std::io::{self, BufReader, Read};

use flate2::bufread::MultiGzDecoder;

use crate::codec::BcfRecordBuf;
use crate::error::BcfError;
use crate::header::BcfHeader;
use crate::{Limits, BCF_MAGIC_V2_1, BCF_MAGIC_V2_2, BGZF_EOF_BLOCK};

const IO_CHUNK_BYTES: usize = 64 * 1024;
const RECORD_GROW_CHUNK_BYTES: usize = 64 * 1024;

/// Wrapper around the compressed input stream that replays validated leading
/// magic bytes, maintains a rolling 28-byte tail window for SAMv1 §4.1.2 BGZF
/// EOF detection, and captures underlying I/O errors cleanly.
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
        let n = reader.prefix.len();
        if n >= 28 {
            reader.tail.copy_from_slice(&reader.prefix[n - 28..]);
            reader.tail_len = 28;
        } else {
            reader.tail[..n].copy_from_slice(&reader.prefix);
            reader.tail_len = n;
        }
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
                    self.io_error = Some(io::Error::new(err.kind(), err.to_string()));
                    return Err(err);
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod parallel {
    use std::collections::BTreeMap;
    use std::io::{self, Read};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::JoinHandle;

    use flate2::Crc;

    use crate::BGZF_EOF_BLOCK;

    struct RawBlock {
        seq: u64,
        compressed: Vec<u8>,
        expected_crc: u32,
        expected_isize: u32,
    }

    struct InflatedBlock {
        seq: u64,
        result: Result<Vec<u8>, String>,
    }

    fn parse_bgzf_block_from_reader<R: Read>(
        reader: &mut R,
        first_header: &mut Option<Vec<u8>>,
        last_block_was_eof: &mut bool,
    ) -> Result<Option<RawBlock>, io::Error> {
        let mut hdr = [0u8; 18];
        let mut filled = 0usize;
        if let Some(pref) = first_header.take() {
            let take = pref.len().min(18);
            hdr[..take].copy_from_slice(&pref[..take]);
            filled = take;
            if pref.len() > 18 {
                // Only called when initial prefix <= 18 bytes.
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected oversized BGZF prefix",
                ));
            }
        }
        while filled < 18 {
            match reader.read(&mut hdr[filled..]) {
                Ok(0) => {
                    if filled == 0 {
                        return Ok(None);
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated BGZF block header",
                    ));
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if hdr[0] != 0x1f || hdr[1] != 0x8b || hdr[2] != 8 || (hdr[3] & 0x04) == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a BGZF block header",
            ));
        }
        let xlen = u16::from_le_bytes([hdr[10], hdr[11]]) as usize;
        if xlen < 6 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "BGZF XLEN too short",
            ));
        }
        let mut extra = vec![0u8; xlen];
        extra[..6].copy_from_slice(&hdr[12..18]);
        if xlen > 6 {
            reader.read_exact(&mut extra[6..])?;
        }
        let mut bsize: Option<usize> = None;
        let mut off = 0usize;
        while off + 4 <= xlen {
            let si1 = extra[off];
            let si2 = extra[off + 1];
            let slen = u16::from_le_bytes([extra[off + 2], extra[off + 3]]) as usize;
            off += 4;
            if off + slen > xlen {
                break;
            }
            if si1 == b'B' && si2 == b'C' && slen == 2 {
                bsize = Some(u16::from_le_bytes([extra[off], extra[off + 1]]) as usize);
            }
            off += slen;
        }
        let bsize = bsize.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "missing BGZF BC subfield")
        })?;
        let block_total = bsize + 1;
        let header_total = 12 + xlen;
        if block_total < header_total + 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid BGZF BSIZE smaller than header + trailer",
            ));
        }
        let cdata_len = block_total - header_total - 8;
        let mut rest = vec![0u8; cdata_len + 8];
        reader.read_exact(&mut rest)?;

        // Track canonical 28-byte EOF block
        let is_eof = block_total == 28 && xlen == 6 && {
            let mut full = [0u8; 28];
            full[..18].copy_from_slice(&hdr);
            full[18..28].copy_from_slice(&rest);
            full == BGZF_EOF_BLOCK
        };
        *last_block_was_eof = is_eof;

        let expected_crc = u32::from_le_bytes([
            rest[cdata_len],
            rest[cdata_len + 1],
            rest[cdata_len + 2],
            rest[cdata_len + 3],
        ]);
        let expected_isize = u32::from_le_bytes([
            rest[cdata_len + 4],
            rest[cdata_len + 5],
            rest[cdata_len + 6],
            rest[cdata_len + 7],
        ]);
        rest.truncate(cdata_len);

        Ok(Some(RawBlock {
            seq: 0,
            compressed: rest,
            expected_crc,
            expected_isize,
        }))
    }

    pub(super) struct ParallelBgzfReader<R: Read> {
        inner: R,
        first_header: Option<Vec<u8>>,
        last_block_was_eof: bool,
        eof_reached: bool,
        next_submit_seq: u64,
        next_emit_seq: u64,
        in_flight: usize,
        max_in_flight: usize,
        tx: Option<mpsc::Sender<RawBlock>>,
        rx: mpsc::Receiver<InflatedBlock>,
        workers: Vec<JoinHandle<()>>,
        reorder: BTreeMap<u64, Vec<u8>>,
        current: Vec<u8>,
        current_pos: usize,
    }

    impl<R: Read> ParallelBgzfReader<R> {
        pub(super) fn new(inner: R, first_header: Vec<u8>, threads: usize) -> Self {
            let workers_n = threads.max(2);
            let (work_tx, work_rx) = mpsc::channel::<RawBlock>();
            let work_rx = Arc::new(Mutex::new(work_rx));
            let (res_tx, res_rx) = mpsc::channel::<InflatedBlock>();
            let mut workers = Vec::with_capacity(workers_n);

            for _ in 0..workers_n {
                let wrx = Arc::clone(&work_rx);
                let rtx = res_tx.clone();
                workers.push(std::thread::spawn(move || {
                    let mut decompressor = flate2::Decompress::new(false);
                    loop {
                        let block = {
                            let Ok(guard) = wrx.lock() else {
                                break;
                            };
                            match guard.recv() {
                                Ok(b) => b,
                                Err(_) => break,
                            }
                        };
                        let cap = (block.expected_isize as usize).min(65_536);
                        let mut out = Vec::with_capacity(cap);
                        decompressor.reset(false);
                        let mut consumed = 0usize;
                        let mut inflate_err: Option<String> = None;
                        let cdata = block.compressed.as_slice();
                        loop {
                            if out.len() > 65_536 {
                                inflate_err = Some(
                                    "BGZF deflate error: block exceeded 65,536 bytes".to_string(),
                                );
                                break;
                            }
                            if out.len() == out.capacity() {
                                let grow = 65_536usize.saturating_sub(out.len()).clamp(1, 8192);
                                out.reserve(grow);
                            }
                            let before_in = decompressor.total_in();
                            let before_out = decompressor.total_out();
                            match decompressor.decompress_vec(
                                &cdata[consumed..],
                                &mut out,
                                flate2::FlushDecompress::Finish,
                            ) {
                                Ok(flate2::Status::StreamEnd) => {
                                    if out.len() > 65_536 {
                                        inflate_err = Some(
                                            "BGZF deflate error: block exceeded 65,536 bytes"
                                                .to_string(),
                                        );
                                    }
                                    break;
                                }
                                Ok(flate2::Status::Ok | flate2::Status::BufError) => {
                                    let d_in = (decompressor.total_in() - before_in) as usize;
                                    let d_out = (decompressor.total_out() - before_out) as usize;
                                    consumed += d_in;
                                    if d_in == 0 && d_out == 0 {
                                        inflate_err = Some(
                                            "BGZF deflate error: truncated or oversized block"
                                                .to_string(),
                                        );
                                        break;
                                    }
                                }
                                Err(e) => {
                                    inflate_err = Some(format!("BGZF deflate error: {e}"));
                                    break;
                                }
                            }
                        }
                        let res = if let Some(err) = inflate_err {
                            Err(err)
                        } else {
                            let mut crc = Crc::new();
                            crc.update(&out);
                            if crc.sum() != block.expected_crc {
                                Err(format!(
                                    "BGZF CRC32 mismatch (expected {:08x}, got {:08x})",
                                    block.expected_crc,
                                    crc.sum()
                                ))
                            } else if (out.len() as u32) != block.expected_isize {
                                Err(format!(
                                    "BGZF ISIZE mismatch (expected {}, got {})",
                                    block.expected_isize,
                                    out.len()
                                ))
                            } else {
                                Ok(out)
                            }
                        };
                        if rtx
                            .send(InflatedBlock {
                                seq: block.seq,
                                result: res,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }));
            }

            Self {
                inner,
                first_header: Some(first_header),
                last_block_was_eof: false,
                eof_reached: false,
                next_submit_seq: 0,
                next_emit_seq: 0,
                in_flight: 0,
                max_in_flight: workers_n * 2,
                tx: Some(work_tx),
                rx: res_rx,
                workers,
                reorder: BTreeMap::new(),
                current: Vec::new(),
                current_pos: 0,
            }
        }

        pub(super) fn has_bgzf_eof(&self) -> bool {
            self.last_block_was_eof
        }

        fn fill_queue(&mut self) -> io::Result<()> {
            while !self.eof_reached && self.in_flight < self.max_in_flight {
                match parse_bgzf_block_from_reader(
                    &mut self.inner,
                    &mut self.first_header,
                    &mut self.last_block_was_eof,
                )? {
                    Some(mut blk) => {
                        blk.seq = self.next_submit_seq;
                        self.next_submit_seq += 1;
                        self.in_flight += 1;
                        if let Some(tx) = &self.tx {
                            let _ = tx.send(blk);
                        }
                    }
                    None => {
                        self.eof_reached = true;
                        self.tx = None;
                    }
                }
            }
            Ok(())
        }
    }

    impl<R: Read> Read for ParallelBgzfReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            loop {
                if self.current_pos < self.current.len() {
                    let avail = self.current.len() - self.current_pos;
                    let n = avail.min(buf.len());
                    buf[..n].copy_from_slice(&self.current[self.current_pos..self.current_pos + n]);
                    self.current_pos += n;
                    return Ok(n);
                }
                if let Some(next_buf) = self.reorder.remove(&self.next_emit_seq) {
                    self.next_emit_seq += 1;
                    self.current = next_buf;
                    self.current_pos = 0;
                    continue;
                }
                self.fill_queue()?;
                if self.in_flight == 0 && self.eof_reached {
                    return Ok(0);
                }
                let inflated = self.rx.recv().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "parallel BGZF worker aborted")
                })?;
                self.in_flight -= 1;
                let bytes = inflated
                    .result
                    .map_err(|msg| io::Error::new(io::ErrorKind::InvalidData, msg))?;
                self.reorder.insert(inflated.seq, bytes);
            }
        }
    }

    impl<R: Read> Drop for ParallelBgzfReader<R> {
        fn drop(&mut self) {
            self.tx = None;
            for w in self.workers.drain(..) {
                let _ = w.join();
            }
        }
    }
}

enum DecoderBackend<R: Read> {
    Single(MultiGzDecoder<BufReader<PrefixedBgzfReader<R>>>),
    #[cfg(not(target_arch = "wasm32"))]
    Parallel(parallel::ParallelBgzfReader<BufReader<R>>),
}

impl<R: Read> DecoderBackend<R> {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            DecoderBackend::Single(d) => d.read(buf),
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::Parallel(p) => p.read(buf),
        }
    }

    fn take_io_error(&mut self) -> Option<io::Error> {
        match self {
            DecoderBackend::Single(d) => d.get_mut().get_mut().io_error.take(),
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::Parallel(_) => None,
        }
    }

    fn has_bgzf_eof(&self) -> bool {
        match self {
            DecoderBackend::Single(d) => d.get_ref().get_ref().has_bgzf_eof(),
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::Parallel(p) => p.has_bgzf_eof(),
        }
    }
}

/// Streaming GA4GH BCFv2.2 reader over any [`Read`] source.
pub struct BcfReader<R: Read> {
    decoder: DecoderBackend<R>,
    header: BcfHeader,
    limits: Limits,
    decompressed_bytes: u64,
    records_read: u64,
    finished_stream: bool,
    single_buf: Vec<u8>,
    single_pos: usize,
    single_len: usize,
}

impl<R: Read> BcfReader<R> {
    /// Open a BGZF/gzip-compressed BCFv2.2 stream and parse its header and dictionaries.
    pub fn new(mut inner: R, limits: Limits) -> Result<Self, BcfError> {
        // Peek up to 18 bytes to validate gzip magic (1f 8b) and check for BGZF extra header.
        let mut prefix = Vec::with_capacity(18);
        let mut tmp = [0u8; 18];
        while prefix.len() < 18 {
            match inner.read(&mut tmp[..18 - prefix.len()]) {
                Ok(0) => break,
                Ok(n) => prefix.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(BcfError::Io(e)),
            }
        }
        if prefix.len() < 2 || prefix[0] != 0x1f || prefix[1] != 0x8b {
            return Err(BcfError::NotGzip {
                found_prefix: prefix.into_iter().take(4).collect(),
            });
        }

        let is_bgzf_prefix = prefix.len() == 18
            && prefix[2] == 8
            && (prefix[3] & 0x04) != 0
            && u16::from_le_bytes([prefix[10], prefix[11]]) >= 6
            && prefix[12] == b'B'
            && prefix[13] == b'C'
            && u16::from_le_bytes([prefix[14], prefix[15]]) == 2;

        #[cfg(not(target_arch = "wasm32"))]
        let decoder = if limits.threads > 1 && is_bgzf_prefix {
            DecoderBackend::Parallel(parallel::ParallelBgzfReader::new(
                BufReader::with_capacity(IO_CHUNK_BYTES, inner),
                prefix,
                limits.threads,
            ))
        } else {
            let prefixed = PrefixedBgzfReader::new(inner, prefix);
            DecoderBackend::Single(MultiGzDecoder::new(BufReader::with_capacity(
                IO_CHUNK_BYTES,
                prefixed,
            )))
        };

        #[cfg(target_arch = "wasm32")]
        let decoder = {
            let _ = is_bgzf_prefix;
            let prefixed = PrefixedBgzfReader::new(inner, prefix);
            DecoderBackend::Single(MultiGzDecoder::new(BufReader::with_capacity(
                IO_CHUNK_BYTES,
                prefixed,
            )))
        };

        let single_buf = match decoder {
            DecoderBackend::Single(_) => vec![0u8; IO_CHUNK_BYTES],
            #[cfg(not(target_arch = "wasm32"))]
            DecoderBackend::Parallel(_) => Vec::new(),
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
            single_buf,
            single_pos: 0,
            single_len: 0,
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
        let has_eof = self.decoder.has_bgzf_eof();
        if require_bgzf_eof && !has_eof {
            return Err(BcfError::MissingBgzfEof);
        }
        Ok(has_eof)
    }

    fn read_raw(&mut self, buf: &mut [u8]) -> Result<usize, BcfError> {
        if buf.is_empty() {
            return Ok(0);
        }
        if matches!(self.decoder, DecoderBackend::Single(_)) {
            if self.single_pos >= self.single_len {
                let allowed = self
                    .limits
                    .max_decompressed_bytes
                    .saturating_sub(self.decompressed_bytes)
                    .saturating_add(1)
                    .min(self.single_buf.len() as u64) as usize;
                let filled = match self.decoder.read_bytes(&mut self.single_buf[..allowed]) {
                    Ok(n) => n,
                    Err(err) => {
                        if let Some(io_err) = self.decoder.take_io_error() {
                            return Err(BcfError::Io(io_err));
                        }
                        return Err(BcfError::CorruptGzip {
                            detail: err.to_string(),
                        });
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
            buf[..take].copy_from_slice(&self.single_buf[self.single_pos..self.single_pos + take]);
            self.single_pos += take;
            self.decompressed_bytes = self.decompressed_bytes.saturating_add(take as u64);
            if self.decompressed_bytes > self.limits.max_decompressed_bytes {
                return Err(BcfError::DecompressedTooLarge {
                    limit: self.limits.max_decompressed_bytes,
                });
            }
            return Ok(take);
        }
        match self.decoder.read_bytes(buf) {
            Ok(n) => {
                self.decompressed_bytes = self.decompressed_bytes.saturating_add(n as u64);
                if self.decompressed_bytes > self.limits.max_decompressed_bytes {
                    return Err(BcfError::DecompressedTooLarge {
                        limit: self.limits.max_decompressed_bytes,
                    });
                }
                Ok(n)
            }
            Err(err) => {
                if let Some(io_err) = self.decoder.take_io_error() {
                    return Err(BcfError::Io(io_err));
                }
                Err(BcfError::CorruptGzip {
                    detail: err.to_string(),
                })
            }
        }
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
        if matches!(self.decoder, DecoderBackend::Single(_))
            && self.single_pos + len <= self.single_len
        {
            let next_decompressed = self.decompressed_bytes.saturating_add(len as u64);
            if next_decompressed > self.limits.max_decompressed_bytes {
                return Err(BcfError::DecompressedTooLarge {
                    limit: self.limits.max_decompressed_bytes,
                });
            }
            dst.extend_from_slice(&self.single_buf[self.single_pos..self.single_pos + len]);
            self.single_pos += len;
            self.decompressed_bytes = next_decompressed;
            return Ok(());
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
