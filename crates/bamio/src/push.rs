//! Push-based incremental BGZF/gzip + SAMv1 §4.2 binary BAM decoder
//! (`ADR-0013` / `moonwater-stream-v1`).
//!
//! Accepts arbitrarily chunked compressed BAM bytes via [`PushBamDecoder::push`]
//! and finalizes via [`PushBamDecoder::finish`], maintaining exact validation
//! and semantic parity with [`crate::BamReader`] while keeping peak internal
//! buffer memory bounded to `O(1)` (`~128 KiB` + max single record).

use std::fmt;
use std::io::{self, Write};

use flate2::write::MultiGzDecoder;

use crate::error::BamError;
use crate::record::BamRecordBuf;
use crate::{BamHeader, Limits, ReferenceSeq, BGZF_EOF_BLOCK};

/// Maximum compressed slice fed per inflate-and-drain step (8 KiB).
///
/// Keeps peak decompressed backlog small even when the caller pushes multi-MiB chunks.
const COMPRESSED_FEED_STEP: usize = 8 * 1024;

/// Shift unread bytes to the front of [`DecompSink`] once consumed prefix reaches 64 KiB.
const COMPACT_SHIFT_THRESHOLD: usize = 64 * 1024;

/// Shrink [`DecompSink`] backing allocation back to 64 KiB if it grew past 256 KiB and drained.
const COMPACT_SHRINK_THRESHOLD: usize = 256 * 1024;
const COMPACT_TARGET_CAP: usize = 64 * 1024;

/// Maximum buffered `@HD` line length when scanning SAM header text for `SO:`.
const MAX_HD_LINE_BYTES: usize = 64 * 1024;

/// Structured error returned by [`PushBamDecoder::push`] and [`PushBamDecoder::finish`].
#[derive(Debug)]
pub enum PushBamError<E> {
    /// BAM/BGZF/gzip decoding, validation, or execution-limit error.
    Bam(BamError),
    /// Error returned by the caller-supplied `on_record` callback.
    Callback(E),
}

impl<E> From<BamError> for PushBamError<E> {
    fn from(err: BamError) -> Self {
        PushBamError::Bam(err)
    }
}

impl<E: fmt::Display> fmt::Display for PushBamError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PushBamError::Bam(err) => fmt::Display::fmt(err, f),
            PushBamError::Callback(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PushBamError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PushBamError::Bam(err) => Some(err),
            PushBamError::Callback(err) => Some(err),
        }
    }
}

/// Compacting decompressed-byte sink enforcing [`Limits::max_decompressed_bytes`]
/// incrementally on every inflated chunk from `flate2::write::MultiGzDecoder`.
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

    #[inline]
    fn available(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    #[inline]
    fn len(&self) -> usize {
        self.buf.len() - self.pos
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn consume(&mut self, n: usize) {
        debug_assert!(n <= self.len());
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
        out.copy_from_slice(&self.buf[self.pos..self.pos + N]);
        self.consume(N);
        Some(out)
    }

    fn take_u32_le(&mut self) -> Option<u32> {
        self.take_array::<4>().map(u32::from_le_bytes)
    }
}

impl Write for DecompSink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let next = self.decompressed_bytes.checked_add(data.len() as u64);
        match next {
            Some(total) if total <= self.max_decompressed_bytes => {
                self.decompressed_bytes = total;
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            _ => {
                self.limit_exceeded = true;
                Err(io::Error::other(
                    "decompressed BAM stream exceeds max_decompressed_bytes limit",
                ))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Incremental scanner for `@HD\t...SO:<val>` in SAM header text, optionally
/// retaining the raw SAM header text bytes when `retain_text` is `true`.
struct SamHeaderScanner {
    l_text: u32,
    remaining: u64,
    at_line_start: bool,
    in_hd_line: bool,
    found_hd: bool,
    hd_prefix: [u8; 4],
    hd_prefix_len: usize,
    hd_line: Vec<u8>,
    sort_order: Option<String>,
    retained: Option<Vec<u8>>,
}

impl SamHeaderScanner {
    fn new(l_text: u32, retain_text: bool) -> Self {
        Self {
            l_text,
            remaining: u64::from(l_text),
            at_line_start: true,
            in_hd_line: false,
            found_hd: false,
            hd_prefix: [0u8; 4],
            hd_prefix_len: 0,
            hd_line: Vec::new(),
            sort_order: None,
            retained: if retain_text { Some(Vec::new()) } else { None },
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        if let Some(out) = self.retained.as_mut() {
            out.extend_from_slice(bytes);
        }
        if self.found_hd {
            return;
        }
        for &b in bytes {
            if b == b'\n' {
                if self.in_hd_line {
                    self.sort_order = extract_so_token(&self.hd_line);
                    self.found_hd = true;
                    break;
                }
                self.at_line_start = true;
                self.in_hd_line = false;
                self.hd_prefix_len = 0;
            } else if self.in_hd_line {
                if self.hd_line.len() < MAX_HD_LINE_BYTES {
                    self.hd_line.push(b);
                }
            } else if self.at_line_start {
                if self.hd_prefix_len == 0 && b != b'@' {
                    self.at_line_start = false;
                } else {
                    self.hd_prefix[self.hd_prefix_len] = b;
                    self.hd_prefix_len += 1;
                    if self.hd_prefix_len == 4 {
                        if &self.hd_prefix == b"@HD\t" {
                            self.in_hd_line = true;
                            self.hd_line.clear();
                        } else {
                            self.at_line_start = false;
                        }
                    }
                }
            }
        }
    }

    fn finalize(mut self) -> (Option<String>, Option<Vec<u8>>) {
        if !self.found_hd && self.in_hd_line {
            self.sort_order = extract_so_token(&self.hd_line);
        }
        (self.sort_order, self.retained)
    }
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

enum ParseState {
    Magic,
    HeaderLText,
    HeaderText(SamHeaderScanner),
    HeaderNRef {
        l_text: u32,
        sort_order: Option<String>,
    },
    HeaderRefNameLen {
        l_text: u32,
        sort_order: Option<String>,
        n_ref: u32,
        references: Vec<ReferenceSeq>,
    },
    HeaderRefNameBytes {
        l_text: u32,
        sort_order: Option<String>,
        n_ref: u32,
        references: Vec<ReferenceSeq>,
        remaining: usize,
    },
    HeaderRefLen {
        l_text: u32,
        sort_order: Option<String>,
        n_ref: u32,
        references: Vec<ReferenceSeq>,
        name: String,
    },
    RecordBlockSize,
    RecordFixedHeader {
        block_size: u32,
    },
    RecordReadName {
        read_name_pos: usize,
        rn_len: usize,
        n_cigar_op: u16,
        tail_total: u64,
    },
    RecordCigar {
        cigar_rem: usize,
        partial: [u8; 4],
        partial_len: usize,
        tail_total: u64,
    },
    RecordTail {
        tail_rem: u64,
    },
}

struct BamParserState {
    limits: Limits,
    retain_header_text: bool,
    state: ParseState,
    name_buf: Vec<u8>,
    retained_header_text: Option<Vec<u8>>,
    header: Option<BamHeader>,
    record_buf: BamRecordBuf,
    record_index: u64,
}

impl BamParserState {
    fn new(limits: Limits, retain_header_text: bool) -> Self {
        Self {
            limits,
            retain_header_text,
            state: ParseState::Magic,
            name_buf: Vec::new(),
            retained_header_text: None,
            header: None,
            record_buf: BamRecordBuf::new(),
            record_index: 0,
        }
    }

    fn drain<E>(
        &mut self,
        sink: &mut DecompSink,
        on_record: &mut impl FnMut(&BamHeader, &BamRecordBuf) -> Result<(), E>,
    ) -> Result<(), PushBamError<E>> {
        loop {
            match &mut self.state {
                ParseState::Magic => {
                    let Some(magic) = sink.take_array::<4>() else {
                        return Ok(());
                    };
                    if &magic != b"BAM\x01" {
                        if magic[0] == b'@' {
                            return Err(BamError::InvalidBamMagic(
                                "decompressed stream appears to be plain-text SAM, not binary BAM"
                                    .to_string(),
                            )
                            .into());
                        }
                        return Err(BamError::InvalidBamMagic(
                            "decompressed stream does not start with SAMv1 magic BAM\\x01"
                                .to_string(),
                        )
                        .into());
                    }
                    self.state = ParseState::HeaderLText;
                }

                ParseState::HeaderLText => {
                    let Some(l_text) = sink.take_u32_le() else {
                        return Ok(());
                    };
                    if u64::from(l_text) > self.limits.max_header_text_bytes as u64 {
                        return Err(BamError::HeaderTextTooLarge {
                            limit: self.limits.max_header_text_bytes,
                        }
                        .into());
                    }
                    self.state = ParseState::HeaderText(SamHeaderScanner::new(
                        l_text,
                        self.retain_header_text,
                    ));
                }

                ParseState::HeaderText(scanner) => {
                    if scanner.remaining > 0 {
                        let avail = sink.available();
                        if avail.is_empty() {
                            return Ok(());
                        }
                        let take = (avail.len() as u64).min(scanner.remaining) as usize;
                        scanner.feed(&avail[..take]);
                        scanner.remaining -= take as u64;
                        sink.consume(take);
                        if scanner.remaining > 0 {
                            return Ok(());
                        }
                    }
                    let ParseState::HeaderText(scanner) =
                        std::mem::replace(&mut self.state, ParseState::RecordBlockSize)
                    else {
                        unreachable!();
                    };
                    let l_text = scanner.l_text;
                    let (sort_order, header_text) = scanner.finalize();
                    self.retained_header_text = header_text;
                    self.state = ParseState::HeaderNRef { l_text, sort_order };
                }

                ParseState::HeaderNRef { .. } => {
                    let Some(n_ref) = sink.take_u32_le() else {
                        return Ok(());
                    };
                    if n_ref > self.limits.max_references {
                        return Err(BamError::TooManyReferences {
                            limit: self.limits.max_references,
                        }
                        .into());
                    }
                    let ParseState::HeaderNRef { l_text, sort_order } =
                        std::mem::replace(&mut self.state, ParseState::RecordBlockSize)
                    else {
                        unreachable!();
                    };
                    if n_ref == 0 {
                        self.header = Some(BamHeader {
                            references: Vec::new(),
                            header_text_bytes: u64::from(l_text),
                            sort_order,
                            header_text: self.retained_header_text.take(),
                        });
                        self.state = ParseState::RecordBlockSize;
                    } else {
                        let references = Vec::with_capacity((n_ref as usize).min(4096));
                        self.state = ParseState::HeaderRefNameLen {
                            l_text,
                            sort_order,
                            n_ref,
                            references,
                        };
                    }
                }

                ParseState::HeaderRefNameLen { .. } => {
                    let Some(l_name) = sink.take_u32_le() else {
                        return Ok(());
                    };
                    if l_name < 2 {
                        return Err(BamError::InvalidRefName(
                            "reference sequence name length must be >= 2 (including NUL terminator)"
                                .to_string(),
                        )
                        .into());
                    }
                    if u64::from(l_name) > self.limits.max_ref_name_bytes as u64 {
                        return Err(BamError::RefNameTooLong {
                            limit: self.limits.max_ref_name_bytes,
                        }
                        .into());
                    }
                    self.name_buf.clear();
                    let ParseState::HeaderRefNameLen {
                        l_text,
                        sort_order,
                        n_ref,
                        references,
                    } = std::mem::replace(&mut self.state, ParseState::RecordBlockSize)
                    else {
                        unreachable!();
                    };
                    self.state = ParseState::HeaderRefNameBytes {
                        l_text,
                        sort_order,
                        n_ref,
                        references,
                        remaining: l_name as usize,
                    };
                }

                ParseState::HeaderRefNameBytes { remaining, .. } => {
                    if *remaining > 0 {
                        let avail = sink.available();
                        if avail.is_empty() {
                            return Ok(());
                        }
                        let take = avail.len().min(*remaining);
                        self.name_buf.extend_from_slice(&avail[..take]);
                        *remaining -= take;
                        sink.consume(take);
                        if *remaining > 0 {
                            return Ok(());
                        }
                    }
                    if self.name_buf.last() != Some(&0) {
                        return Err(BamError::InvalidRefName(
                            "reference sequence name is missing trailing NUL byte".to_string(),
                        )
                        .into());
                    }
                    let raw_name = &self.name_buf[..self.name_buf.len() - 1];
                    if raw_name.contains(&0) {
                        return Err(BamError::InvalidRefName(
                            "reference sequence name contains interior NUL byte".to_string(),
                        )
                        .into());
                    }
                    let name = std::str::from_utf8(raw_name)
                        .map_err(|_| {
                            BamError::InvalidRefName(
                                "reference sequence name is not valid UTF-8".to_string(),
                            )
                        })?
                        .to_string();
                    let ParseState::HeaderRefNameBytes {
                        l_text,
                        sort_order,
                        n_ref,
                        references,
                        ..
                    } = std::mem::replace(&mut self.state, ParseState::RecordBlockSize)
                    else {
                        unreachable!();
                    };
                    self.state = ParseState::HeaderRefLen {
                        l_text,
                        sort_order,
                        n_ref,
                        references,
                        name,
                    };
                }

                ParseState::HeaderRefLen { .. } => {
                    let Some(l_ref) = sink.take_u32_le() else {
                        return Ok(());
                    };
                    let ParseState::HeaderRefLen {
                        l_text,
                        sort_order,
                        n_ref,
                        mut references,
                        name,
                    } = std::mem::replace(&mut self.state, ParseState::RecordBlockSize)
                    else {
                        unreachable!();
                    };
                    references.push(ReferenceSeq {
                        name,
                        length: l_ref,
                    });
                    if references.len() == n_ref as usize {
                        self.header = Some(BamHeader {
                            references,
                            header_text_bytes: u64::from(l_text),
                            sort_order,
                            header_text: self.retained_header_text.take(),
                        });
                        self.name_buf = Vec::new();
                        self.state = ParseState::RecordBlockSize;
                    } else {
                        self.state = ParseState::HeaderRefNameLen {
                            l_text,
                            sort_order,
                            n_ref,
                            references,
                        };
                    }
                }

                ParseState::RecordBlockSize => {
                    let Some(block_size) = sink.take_u32_le() else {
                        return Ok(());
                    };
                    if block_size < 32 {
                        return Err(BamError::InvalidRecordFraming {
                            record: self.record_index,
                            message: format!(
                                "block_size ({block_size}) is smaller than fixed 32-byte header"
                            ),
                        }
                        .into());
                    }
                    self.state = ParseState::RecordFixedHeader { block_size };
                }

                ParseState::RecordFixedHeader { block_size } => {
                    let block_size = *block_size;
                    let Some(hdr) = sink.take_array::<32>() else {
                        return Ok(());
                    };
                    let record_index = self.record_index;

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

                    let n_ref = self
                        .header
                        .as_ref()
                        .expect("header parsed before records")
                        .references
                        .len() as u32;
                    let n_ref_i64 = i64::from(n_ref);
                    if ref_id < -1 || i64::from(ref_id) >= n_ref_i64 {
                        return Err(BamError::InvalidRefId {
                            record: record_index,
                            field: "ref_id",
                            value: ref_id,
                            reference_count: n_ref,
                        }
                        .into());
                    }
                    if next_ref_id < -1 || i64::from(next_ref_id) >= n_ref_i64 {
                        return Err(BamError::InvalidRefId {
                            record: record_index,
                            field: "next_ref_id",
                            value: next_ref_id,
                            reference_count: n_ref,
                        }
                        .into());
                    }
                    if l_read_name == 0 {
                        return Err(BamError::InvalidReadName {
                            record: record_index,
                            message: "l_read_name must be >= 1".to_string(),
                        }
                        .into());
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
                        }
                        .into());
                    }
                    let aux_bytes = block_size_u64 - min_block_size;

                    let tail_total = seq_bytes
                        .checked_add(qual_bytes)
                        .and_then(|v| v.checked_add(aux_bytes))
                        .ok_or(BamError::Overflow)?;
                    let seq_len_usize =
                        usize::try_from(seq_bytes).map_err(|_| BamError::Overflow)?;
                    let qual_len_usize =
                        usize::try_from(qual_bytes).map_err(|_| BamError::Overflow)?;
                    let aux_offset = seq_len_usize
                        .checked_add(qual_len_usize)
                        .ok_or(BamError::Overflow)?;

                    self.record_buf.record_index = record_index;
                    self.record_buf.ref_id = ref_id;
                    self.record_buf.pos = pos;
                    self.record_buf.l_read_name = l_read_name;
                    self.record_buf.mapq = mapq;
                    self.record_buf.bin = bin;
                    self.record_buf.flag = flag;
                    self.record_buf.l_seq = l_seq;
                    self.record_buf.next_ref_id = next_ref_id;
                    self.record_buf.next_pos = next_pos;
                    self.record_buf.tlen = tlen;
                    self.record_buf.qual_offset = seq_len_usize;
                    self.record_buf.aux_offset = aux_offset;
                    self.record_buf.cigar.clear();
                    self.record_buf.data.clear();

                    self.state = ParseState::RecordReadName {
                        read_name_pos: 0,
                        rn_len: usize::from(l_read_name),
                        n_cigar_op,
                        tail_total,
                    };
                }

                ParseState::RecordReadName {
                    read_name_pos,
                    rn_len,
                    n_cigar_op,
                    tail_total,
                } => {
                    let avail = sink.available();
                    let need = *rn_len - *read_name_pos;
                    if need > 0 {
                        if avail.is_empty() {
                            return Ok(());
                        }
                        let take = avail.len().min(need);
                        self.record_buf.read_name[*read_name_pos..*read_name_pos + take]
                            .copy_from_slice(&avail[..take]);
                        *read_name_pos += take;
                        sink.consume(take);
                        if *read_name_pos < *rn_len {
                            return Ok(());
                        }
                    }
                    if self.record_buf.read_name[*rn_len - 1] != 0 {
                        return Err(BamError::InvalidReadName {
                            record: self.record_index,
                            message: "read name is missing trailing NUL byte".to_string(),
                        }
                        .into());
                    }
                    let n_cigar_op = *n_cigar_op;
                    let tail_total = *tail_total;
                    if n_cigar_op == 0 {
                        self.state = ParseState::RecordTail {
                            tail_rem: tail_total,
                        };
                    } else {
                        self.state = ParseState::RecordCigar {
                            cigar_rem: usize::from(n_cigar_op),
                            partial: [0u8; 4],
                            partial_len: 0,
                            tail_total,
                        };
                    }
                }

                ParseState::RecordCigar {
                    cigar_rem,
                    partial,
                    partial_len,
                    tail_total,
                } => {
                    while *cigar_rem > 0 {
                        if *partial_len > 0 {
                            let avail = sink.available();
                            if avail.is_empty() {
                                return Ok(());
                            }
                            let need = 4 - *partial_len;
                            let take = avail.len().min(need);
                            partial[*partial_len..*partial_len + take]
                                .copy_from_slice(&avail[..take]);
                            *partial_len += take;
                            sink.consume(take);
                            if *partial_len < 4 {
                                return Ok(());
                            }
                            let word = u32::from_le_bytes(*partial);
                            *partial_len = 0;
                            let op = word & 0xF;
                            if op > 8 {
                                return Err(BamError::InvalidCigarOp {
                                    record: self.record_index,
                                    op,
                                }
                                .into());
                            }
                            self.record_buf.cigar.push(word);
                            *cigar_rem -= 1;
                            continue;
                        }

                        let avail = sink.available();
                        if avail.is_empty() {
                            return Ok(());
                        }
                        let full_words = (avail.len() / 4).min(*cigar_rem);
                        if full_words > 0 {
                            let byte_len = full_words * 4;
                            let (chunks, _) = avail[..byte_len].as_chunks::<4>();
                            for &chunk in chunks {
                                let word = u32::from_le_bytes(chunk);
                                let op = word & 0xF;
                                if op > 8 {
                                    return Err(BamError::InvalidCigarOp {
                                        record: self.record_index,
                                        op,
                                    }
                                    .into());
                                }
                                self.record_buf.cigar.push(word);
                            }
                            sink.consume(byte_len);
                            *cigar_rem -= full_words;
                        } else {
                            // 1..=3 trailing bytes of a split CIGAR word.
                            let take = avail.len();
                            partial[..take].copy_from_slice(avail);
                            *partial_len = take;
                            sink.consume(take);
                            return Ok(());
                        }
                    }

                    let tail_total = *tail_total;
                    self.state = ParseState::RecordTail {
                        tail_rem: tail_total,
                    };
                }

                ParseState::RecordTail { tail_rem } => {
                    if *tail_rem > 0 {
                        let avail = sink.available();
                        if avail.is_empty() {
                            return Ok(());
                        }
                        let take = (avail.len() as u64).min(*tail_rem) as usize;
                        self.record_buf.data.extend_from_slice(&avail[..take]);
                        *tail_rem -= take as u64;
                        sink.consume(take);
                        if *tail_rem > 0 {
                            return Ok(());
                        }
                    }

                    let header = self.header.as_ref().expect("header parsed before records");
                    on_record(header, &self.record_buf).map_err(PushBamError::Callback)?;
                    self.record_index =
                        self.record_index.checked_add(1).ok_or(BamError::Overflow)?;
                    self.state = ParseState::RecordBlockSize;
                }
            }
        }
    }

    fn finish_eof(&self, sink: &DecompSink) -> Result<(), BamError> {
        match &self.state {
            ParseState::Magic => Err(BamError::InvalidBamMagic(
                "decompressed stream shorter than 4-byte BAM\\x01 magic".to_string(),
            )),
            ParseState::HeaderLText => Err(BamError::TruncatedBamHeader(
                "unexpected EOF while reading l_text".to_string(),
            )),
            ParseState::HeaderText(_) => Err(BamError::TruncatedBamHeader(
                "unexpected EOF while reading SAM header text".to_string(),
            )),
            ParseState::HeaderNRef { .. } => Err(BamError::TruncatedBamHeader(
                "unexpected EOF while reading n_ref".to_string(),
            )),
            ParseState::HeaderRefNameLen { .. } => Err(BamError::TruncatedBamHeader(
                "unexpected EOF while reading reference l_name".to_string(),
            )),
            ParseState::HeaderRefNameBytes { .. } => Err(BamError::TruncatedBamHeader(
                "unexpected EOF while reading reference name".to_string(),
            )),
            ParseState::HeaderRefLen { .. } => Err(BamError::TruncatedBamHeader(
                "unexpected EOF while reading reference l_ref".to_string(),
            )),
            ParseState::RecordBlockSize => {
                if sink.is_empty() {
                    Ok(())
                } else {
                    Err(BamError::TruncatedBamRecord {
                        record: self.record_index,
                    })
                }
            }
            ParseState::RecordFixedHeader { .. }
            | ParseState::RecordReadName { .. }
            | ParseState::RecordCigar { .. }
            | ParseState::RecordTail { .. } => Err(BamError::TruncatedBamRecord {
                record: self.record_index,
            }),
        }
    }
}

/// Push-based incremental SAMv1 §4.2 binary BAM decoder.
///
/// Decodes BGZF-compressed or RFC 1952 gzip-compressed BAM chunks fed via
/// [`Self::push`] and emits validated records incrementally via callback while
/// maintaining `O(1)` (`~128 KiB` + max single record) internal buffer memory.
pub struct PushBamDecoder {
    limits: Limits,
    require_bgzf_eof: bool,
    prefix: [u8; 4],
    prefix_len: usize,
    tail: [u8; 28],
    tail_len: usize,
    decoder: Option<MultiGzDecoder<DecompSink>>,
    parser: BamParserState,
    finished: bool,
    failed: bool,
}

impl PushBamDecoder {
    /// Create a new push-based BAM decoder with explicit execution [`Limits`]
    /// and `require_bgzf_eof = false`.
    pub fn new(limits: Limits) -> Self {
        Self::with_require_bgzf_eof(limits, false)
    }

    /// Create a new push-based BAM decoder with explicit execution [`Limits`]
    /// and BGZF EOF enforcement policy.
    pub fn with_require_bgzf_eof(limits: Limits, require_bgzf_eof: bool) -> Self {
        Self::with_options(limits, require_bgzf_eof, false)
    }

    /// Create a new push-based BAM decoder with explicit execution [`Limits`],
    /// BGZF EOF enforcement policy, and optional raw SAM header text retention.
    pub fn with_options(limits: Limits, require_bgzf_eof: bool, retain_header_text: bool) -> Self {
        Self {
            limits,
            require_bgzf_eof,
            prefix: [0u8; 4],
            prefix_len: 0,
            tail: [0u8; 28],
            tail_len: 0,
            decoder: None,
            parser: BamParserState::new(limits, retain_header_text),
            finished: false,
            failed: false,
        }
    }

    /// Configure whether [`Self::finish`] requires the trailing 28-byte SAMv1
    /// §4.1.2 `BGZF_EOF_BLOCK` marker.
    pub fn set_require_bgzf_eof(&mut self, require_bgzf_eof: bool) {
        self.require_bgzf_eof = require_bgzf_eof;
    }

    /// Parsed BAM header once the header section has been decoded, or `None` beforehand.
    #[inline]
    pub fn header(&self) -> Option<&BamHeader> {
        self.parser.header.as_ref()
    }

    /// Total alignment records successfully decoded and emitted so far.
    #[inline]
    pub fn records_read(&self) -> u64 {
        self.parser.record_index
    }

    /// Total decompressed BAM bytes processed so far.
    #[inline]
    pub fn decompressed_bytes(&self) -> u64 {
        self.decoder
            .as_ref()
            .map_or(0, |d| d.get_ref().decompressed_bytes)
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

    fn has_bgzf_eof(&self) -> bool {
        self.tail_len == 28 && self.tail == BGZF_EOF_BLOCK
    }

    fn validate_prefix(prefix: &[u8; 4], filled: usize) -> Result<(), BamError> {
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
        if filled == 4 && prefix == b"CRAM" {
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
        Ok(())
    }

    fn feed_compressed<E>(
        &mut self,
        bytes: &[u8],
        on_record: &mut impl FnMut(&BamHeader, &BamRecordBuf) -> Result<(), E>,
    ) -> Result<(), PushBamError<E>> {
        for sub in bytes.chunks(COMPRESSED_FEED_STEP) {
            self.push_tail(sub);
            let decoder = self
                .decoder
                .as_mut()
                .expect("MultiGzDecoder initialized before feeding");

            let mut offset = 0usize;
            while offset < sub.len() {
                match decoder.write(&sub[offset..]) {
                    Ok(0) => {
                        self.failed = true;
                        return Err(BamError::InvalidGzip(
                            "unexpected zero-byte progress while decoding gzip/BGZF stream"
                                .to_string(),
                        )
                        .into());
                    }
                    Ok(n) => {
                        offset += n;
                        if !decoder.get_ref().is_empty() {
                            if let Err(err) = self.parser.drain(decoder.get_mut(), on_record) {
                                self.failed = true;
                                return Err(err);
                            }
                        }
                    }
                    Err(err) => {
                        self.failed = true;
                        if decoder.get_ref().limit_exceeded {
                            return Err(BamError::DecompressedTooLarge {
                                limit: self.limits.max_decompressed_bytes,
                            }
                            .into());
                        }
                        return Err(BamError::InvalidGzip(err.to_string()).into());
                    }
                }
            }

            if decoder.header().is_some() {
                if let Err(err) = decoder.flush() {
                    self.failed = true;
                    if decoder.get_ref().limit_exceeded {
                        return Err(BamError::DecompressedTooLarge {
                            limit: self.limits.max_decompressed_bytes,
                        }
                        .into());
                    }
                    return Err(BamError::InvalidGzip(err.to_string()).into());
                }
                if !decoder.get_ref().is_empty() {
                    if let Err(err) = self.parser.drain(decoder.get_mut(), on_record) {
                        self.failed = true;
                        return Err(err);
                    }
                }
            }
        }
        Ok(())
    }

    /// Push the next chunk of compressed BAM bytes, invoking `on_record` for
    /// each complete validated alignment record decoded from the chunk.
    pub fn push<E>(
        &mut self,
        chunk: &[u8],
        on_record: &mut impl FnMut(&BamHeader, &BamRecordBuf) -> Result<(), E>,
    ) -> Result<(), PushBamError<E>> {
        if self.failed || self.finished {
            return Err(BamError::InvalidGzip(
                "BAM push decoder has already finished or failed".to_string(),
            )
            .into());
        }
        if chunk.is_empty() {
            return Ok(());
        }

        let mut remaining = chunk;
        if self.decoder.is_none() {
            let need = 4 - self.prefix_len;
            let take = remaining.len().min(need);
            self.prefix[self.prefix_len..self.prefix_len + take]
                .copy_from_slice(&remaining[..take]);
            self.prefix_len += take;
            remaining = &remaining[take..];

            if self.prefix_len < 4 {
                return Ok(());
            }

            if let Err(err) = Self::validate_prefix(&self.prefix, self.prefix_len) {
                self.failed = true;
                return Err(err.into());
            }

            let sink = DecompSink::new(self.limits.max_decompressed_bytes);
            self.decoder = Some(MultiGzDecoder::new(sink));
            let prefix = self.prefix;
            self.feed_compressed(&prefix, on_record)?;
        }

        if !remaining.is_empty() {
            self.feed_compressed(remaining, on_record)?;
        }
        Ok(())
    }

    /// Signal EOF on the compressed BAM stream, verify final gzip/BGZF CRC32 &
    /// ISIZE trailers, drain any remaining records, enforce `require_bgzf_eof`,
    /// and return `(header, bgzf_eof_present)`.
    pub fn finish<E>(
        &mut self,
        on_record: &mut impl FnMut(&BamHeader, &BamRecordBuf) -> Result<(), E>,
    ) -> Result<(BamHeader, bool), PushBamError<E>> {
        if self.failed || self.finished {
            return Err(BamError::InvalidGzip(
                "BAM push decoder has already finished or failed".to_string(),
            )
            .into());
        }

        if self.decoder.is_none() {
            self.failed = true;
            Self::validate_prefix(&self.prefix, self.prefix_len)?;
            unreachable!("validate_prefix rejects all prefix_len < 4");
        }

        let decoder = self.decoder.as_mut().expect("decoder initialized");
        if let Err(err) = decoder.try_finish() {
            self.failed = true;
            if decoder.get_ref().limit_exceeded {
                return Err(BamError::DecompressedTooLarge {
                    limit: self.limits.max_decompressed_bytes,
                }
                .into());
            }
            return Err(BamError::InvalidGzip(err.to_string()).into());
        }

        if let Err(err) = self.parser.drain(decoder.get_mut(), on_record) {
            self.failed = true;
            return Err(err);
        }

        if let Err(err) = self.parser.finish_eof(decoder.get_ref()) {
            self.failed = true;
            return Err(err.into());
        }

        let bgzf_eof_present = self.has_bgzf_eof();
        if self.require_bgzf_eof && !bgzf_eof_present {
            self.failed = true;
            return Err(BamError::MissingBgzfEof.into());
        }

        let header = self
            .parser
            .header
            .clone()
            .expect("header parsed before clean EOF");
        self.finished = true;
        Ok((header, bgzf_eof_present))
    }
}
