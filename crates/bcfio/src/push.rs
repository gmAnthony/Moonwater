//! Push-based incremental BGZF/gzip GA4GH BCFv2.2 decoder (`moonwater-stream-v1`).
//!
//! Accepts arbitrarily chunked compressed BCF bytes via [`PushBcfDecoder::push`]
//! and finalizes via [`PushBcfDecoder::finish`], maintaining exact parity with
//! [`crate::BcfReader`] in `O(1)` per-record RAM.

use std::fmt;
use std::io::{self, Write};

use flate2::write::MultiGzDecoder;

use crate::codec::BcfRecordBuf;
use crate::error::BcfError;
use crate::header::BcfHeader;
use crate::{Limits, BCF_MAGIC_V2_1, BCF_MAGIC_V2_2, BGZF_EOF_BLOCK};

const COMPRESSED_FEED_STEP: usize = 8 * 1024;
const COMPACT_SHIFT_THRESHOLD: usize = 64 * 1024;
const COMPACT_SHRINK_THRESHOLD: usize = 256 * 1024;
const COMPACT_TARGET_CAP: usize = 64 * 1024;

/// Structured error returned by [`PushBcfDecoder::push`] and [`PushBcfDecoder::finish`].
#[derive(Debug)]
pub enum PushBcfError<E> {
    Bcf(BcfError),
    Callback(E),
}

impl<E> From<BcfError> for PushBcfError<E> {
    fn from(err: BcfError) -> Self {
        PushBcfError::Bcf(err)
    }
}

impl<E: fmt::Display> fmt::Display for PushBcfError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PushBcfError::Bcf(err) => fmt::Display::fmt(err, f),
            PushBcfError::Callback(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PushBcfError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PushBcfError::Bcf(err) => Some(err),
            PushBcfError::Callback(err) => Some(err),
        }
    }
}

struct DecompSink {
    buf: Vec<u8>,
    pos: usize,
    decompressed_bytes: u64,
    max_decompressed_bytes: u64,
    limit_exceeded: bool,
}

impl DecompSink {
    fn new(max_decompressed_bytes: u64) -> Self {
        Self {
            buf: Vec::with_capacity(COMPACT_TARGET_CAP),
            pos: 0,
            decompressed_bytes: 0,
            max_decompressed_bytes,
            limit_exceeded: false,
        }
    }

    fn available(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    fn len(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
        if self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
            if self.buf.capacity() > COMPACT_SHRINK_THRESHOLD {
                self.buf.shrink_to(COMPACT_TARGET_CAP);
            }
        } else if self.pos >= COMPACT_SHIFT_THRESHOLD && self.pos * 2 >= self.buf.len() {
            self.buf.copy_within(self.pos.., 0);
            self.buf.truncate(self.buf.len() - self.pos);
            self.pos = 0;
        }
    }

    fn take_array<const N: usize>(&mut self) -> Option<[u8; N]> {
        if self.len() < N {
            return None;
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.available()[..N]);
        self.consume(N);
        Some(out)
    }
}

impl Write for DecompSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let next = self.decompressed_bytes.saturating_add(buf.len() as u64);
        if next > self.max_decompressed_bytes {
            self.limit_exceeded = true;
            return Err(io::Error::other("decompressed byte limit exceeded"));
        }
        self.decompressed_bytes = next;
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum Stage {
    Magic,
    HeaderLen,
    HeaderText { remaining: usize },
    RecordSizes,
    RecordBody { l_shared: usize, l_indiv: usize },
}

/// Streaming event emitted by [`PushBcfDecoder`].
pub enum BcfEvent<'a> {
    /// Emitted once immediately after the BCF header and dictionaries finish parsing.
    Header(&'a BcfHeader),
    /// Emitted for each binary BCF variant record (`record_index` is 1-based).
    Record {
        header: &'a BcfHeader,
        record: &'a BcfRecordBuf,
        record_index: u64,
    },
}

/// Incremental push-based BGZF/gzip BCFv2.2 decoder.
pub struct PushBcfDecoder {
    limits: Limits,
    magic_prefix: Vec<u8>,
    tail: [u8; 28],
    tail_len: usize,
    gz: Option<MultiGzDecoder<DecompSink>>,
    stage: Stage,
    header_buf: Vec<u8>,
    header: Option<BcfHeader>,
    record_buf: BcfRecordBuf,
    records_read: u64,
    failed: bool,
}

impl PushBcfDecoder {
    /// Create a new push-based BCF decoder with explicit defensive limits.
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            magic_prefix: Vec::with_capacity(2),
            tail: [0u8; 28],
            tail_len: 0,
            gz: Some(MultiGzDecoder::new(DecompSink::new(
                limits.max_decompressed_bytes,
            ))),
            stage: Stage::Magic,
            header_buf: Vec::new(),
            header: None,
            record_buf: BcfRecordBuf::default(),
            records_read: 0,
            failed: false,
        }
    }

    /// Borrow the parsed BCF header once header parsing has completed.
    pub fn header(&self) -> Option<&BcfHeader> {
        self.header.as_ref()
    }

    /// Push compressed BCF bytes, invoking `on_event` for header completion and each record.
    pub fn push<E, F>(&mut self, chunk: &[u8], mut on_event: F) -> Result<(), PushBcfError<E>>
    where
        F: FnMut(BcfEvent<'_>) -> Result<(), E>,
    {
        if self.failed {
            return Err(PushBcfError::Bcf(BcfError::CorruptGzip {
                detail: "push decoder previously failed".to_string(),
            }));
        }
        if chunk.is_empty() {
            return Ok(());
        }

        // Validate initial 2-byte gzip magic
        if self.magic_prefix.len() < 2 {
            let need = 2 - self.magic_prefix.len();
            let take = need.min(chunk.len());
            self.magic_prefix.extend_from_slice(&chunk[..take]);
            if self.magic_prefix.len() == 2
                && (self.magic_prefix[0] != 0x1f || self.magic_prefix[1] != 0x8b)
            {
                self.failed = true;
                return Err(PushBcfError::Bcf(BcfError::NotGzip {
                    found_prefix: self.magic_prefix.clone(),
                }));
            }
        }

        self.push_tail(chunk);

        for sub in chunk.chunks(COMPRESSED_FEED_STEP) {
            let gz = self.gz.as_mut().expect("active MultiGzDecoder");
            if let Err(err) = gz.write_all(sub) {
                self.failed = true;
                if gz.get_ref().limit_exceeded {
                    return Err(PushBcfError::Bcf(BcfError::DecompressedTooLarge {
                        limit: self.limits.max_decompressed_bytes,
                    }));
                }
                return Err(PushBcfError::Bcf(BcfError::CorruptGzip {
                    detail: err.to_string(),
                }));
            }
            self.drain(&mut on_event)?;
        }
        Ok(())
    }

    /// Finalize the compressed BCF stream, flush any remaining records, and optionally
    /// require the canonical 28-byte SAMv1 §4.1.2 BGZF EOF block.
    pub fn finish<E, F>(
        mut self,
        require_bgzf_eof: bool,
        mut on_event: F,
    ) -> Result<bool, PushBcfError<E>>
    where
        F: FnMut(BcfEvent<'_>) -> Result<(), E>,
    {
        if self.failed {
            return Err(PushBcfError::Bcf(BcfError::CorruptGzip {
                detail: "push decoder previously failed".to_string(),
            }));
        }
        if self.magic_prefix.len() < 2 {
            return Err(PushBcfError::Bcf(BcfError::NotGzip {
                found_prefix: self.magic_prefix,
            }));
        }

        let mut gz = self.gz.take().expect("active MultiGzDecoder");
        if let Err(err) = gz.try_finish() {
            self.failed = true;
            if gz.get_ref().limit_exceeded {
                return Err(PushBcfError::Bcf(BcfError::DecompressedTooLarge {
                    limit: self.limits.max_decompressed_bytes,
                }));
            }
            return Err(PushBcfError::Bcf(BcfError::CorruptGzip {
                detail: err.to_string(),
            }));
        }
        let sink = match gz.finish() {
            Ok(sink) => sink,
            Err(err) => {
                self.failed = true;
                return Err(PushBcfError::Bcf(BcfError::CorruptGzip {
                    detail: err.to_string(),
                }));
            }
        };
        self.gz = Some(MultiGzDecoder::new(sink));
        self.drain(&mut on_event)?;

        let remaining = self.gz.as_ref().map(|g| g.get_ref().len()).unwrap_or(0);
        match self.stage {
            Stage::Magic => {
                return Err(PushBcfError::Bcf(BcfError::TruncatedInput {
                    context: "BCF magic",
                }));
            }
            Stage::HeaderLen => {
                return Err(PushBcfError::Bcf(BcfError::TruncatedInput {
                    context: "header length (l_text)",
                }));
            }
            Stage::HeaderText { .. } => {
                return Err(PushBcfError::Bcf(BcfError::TruncatedInput {
                    context: "BCF header text",
                }));
            }
            Stage::RecordSizes => {
                if remaining > 0 {
                    return Err(PushBcfError::Bcf(BcfError::TruncatedInput {
                        context: "record size prefix (l_shared / l_indiv)",
                    }));
                }
            }
            Stage::RecordBody { .. } => {
                return Err(PushBcfError::Bcf(BcfError::TruncatedInput {
                    context: "record body",
                }));
            }
        }

        let has_eof = self.tail_len == 28 && self.tail == BGZF_EOF_BLOCK;
        if require_bgzf_eof && !has_eof {
            return Err(PushBcfError::Bcf(BcfError::MissingBgzfEof));
        }
        Ok(has_eof)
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

    fn drain<E, F>(&mut self, on_event: &mut F) -> Result<(), PushBcfError<E>>
    where
        F: FnMut(BcfEvent<'_>) -> Result<(), E>,
    {
        loop {
            let sink = self.gz.as_mut().expect("active MultiGzDecoder").get_mut();
            match self.stage {
                Stage::Magic => {
                    let Some(magic) = sink.take_array::<5>() else {
                        return Ok(());
                    };
                    if magic != BCF_MAGIC_V2_2 && magic != BCF_MAGIC_V2_1 {
                        self.failed = true;
                        return Err(PushBcfError::Bcf(BcfError::InvalidMagic {
                            found: magic.to_vec(),
                        }));
                    }
                    self.stage = Stage::HeaderLen;
                }
                Stage::HeaderLen => {
                    let Some(bytes) = sink.take_array::<4>() else {
                        return Ok(());
                    };
                    let l_text = u32::from_le_bytes(bytes) as usize;
                    if l_text > self.limits.max_header_text_bytes {
                        self.failed = true;
                        return Err(PushBcfError::Bcf(BcfError::LimitExceeded {
                            detail: format!(
                                "BCF header length {l_text} exceeds max_header_text_bytes ({})",
                                self.limits.max_header_text_bytes
                            ),
                        }));
                    }
                    self.header_buf.clear();
                    self.stage = Stage::HeaderText { remaining: l_text };
                }
                Stage::HeaderText { remaining } => {
                    let avail = sink.len();
                    let take = avail.min(remaining);
                    if take > 0 {
                        self.header_buf.extend_from_slice(&sink.available()[..take]);
                        sink.consume(take);
                    }
                    let left = remaining - take;
                    if left > 0 {
                        self.stage = Stage::HeaderText { remaining: left };
                        return Ok(());
                    }
                    let header_str = std::str::from_utf8(&self.header_buf).map_err(|e| {
                        self.failed = true;
                        PushBcfError::Bcf(BcfError::InvalidHeader {
                            detail: format!("BCF header text is not valid UTF-8: {e}"),
                        })
                    })?;
                    let parsed = BcfHeader::parse(header_str).map_err(|e| {
                        self.failed = true;
                        PushBcfError::Bcf(e)
                    })?;
                    self.header_buf.clear();
                    self.header_buf.shrink_to_fit();
                    self.header = Some(parsed);
                    on_event(BcfEvent::Header(self.header.as_ref().unwrap()))
                        .map_err(PushBcfError::Callback)?;
                    self.stage = Stage::RecordSizes;
                }
                Stage::RecordSizes => {
                    let Some(sizes) = sink.take_array::<8>() else {
                        return Ok(());
                    };
                    self.records_read += 1;
                    if self.records_read > self.limits.max_records {
                        self.failed = true;
                        return Err(PushBcfError::Bcf(BcfError::LimitExceeded {
                            detail: format!(
                                "BCF record count exceeded max_records ({})",
                                self.limits.max_records
                            ),
                        }));
                    }
                    let l_shared =
                        u32::from_le_bytes([sizes[0], sizes[1], sizes[2], sizes[3]]) as usize;
                    let l_indiv =
                        u32::from_le_bytes([sizes[4], sizes[5], sizes[6], sizes[7]]) as usize;
                    let total = l_shared.checked_add(l_indiv).ok_or_else(|| {
                        self.failed = true;
                        PushBcfError::Bcf(BcfError::LimitExceeded {
                            detail: "BCF record size overflow".to_string(),
                        })
                    })?;
                    if total > self.limits.max_record_bytes {
                        self.failed = true;
                        return Err(PushBcfError::Bcf(BcfError::LimitExceeded {
                            detail: format!(
                                "BCF record #{} size ({total} bytes) exceeds max_record_bytes ({})",
                                self.records_read, self.limits.max_record_bytes
                            ),
                        }));
                    }
                    if l_shared < 24 {
                        self.failed = true;
                        return Err(PushBcfError::Bcf(BcfError::InvalidRecord {
                            record_index: self.records_read,
                            detail: format!(
                                "l_shared ({l_shared}) is smaller than mandatory 24-byte header"
                            ),
                        }));
                    }
                    self.stage = Stage::RecordBody { l_shared, l_indiv };
                }
                Stage::RecordBody { l_shared, l_indiv } => {
                    let total = l_shared + l_indiv;
                    if sink.len() < total {
                        return Ok(());
                    }
                    self.record_buf.clear();
                    self.record_buf
                        .shared
                        .extend_from_slice(&sink.available()[..l_shared]);
                    self.record_buf
                        .indiv
                        .extend_from_slice(&sink.available()[l_shared..total]);
                    sink.consume(total);

                    let hdr = self.header.as_ref().unwrap();
                    on_event(BcfEvent::Record {
                        header: hdr,
                        record: &self.record_buf,
                        record_index: self.records_read,
                    })
                    .map_err(PushBcfError::Callback)?;
                    self.stage = Stage::RecordSizes;
                }
            }
        }
    }
}
