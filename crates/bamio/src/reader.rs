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

/// Wrapper around the raw compressed input stream that replays the 4-byte
/// validated leading prefix, maintains a fixed 28-byte rolling tail window for
/// SAMv1 §4.1.2 BGZF EOF marker detection, and captures genuine underlying I/O errors.
struct PrefixedBgzfReader<R> {
    prefix: [u8; 4],
    prefix_pos: usize,
    prefix_len: usize,
    inner: R,
    tail: [u8; 28],
    tail_len: usize,
    io_error: Option<io::Error>,
}

impl<R: Read> PrefixedBgzfReader<R> {
    fn new(inner: R, prefix: [u8; 4], prefix_len: usize) -> Self {
        let mut reader = Self {
            prefix,
            prefix_pos: 0,
            prefix_len,
            inner,
            tail: [0u8; 28],
            tail_len: 0,
            io_error: None,
        };
        reader.push_tail(&prefix[..prefix_len]);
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
        if self.prefix_pos < self.prefix_len {
            let avail = self.prefix_len - self.prefix_pos;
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

/// Decompressed byte-stream reader enforcing [`Limits::max_decompressed_bytes`]
/// incrementally on every chunk read from `MultiGzDecoder`.
struct BamStream<R: Read> {
    decoder: MultiGzDecoder<BufReader<PrefixedBgzfReader<R>>>,
    decompressed_bytes: u64,
    max_decompressed_bytes: u64,
}

impl<R: Read> BamStream<R> {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, BamError> {
        loop {
            match self.decoder.read(buf) {
                Ok(0) => return Ok(0),
                Ok(n) => {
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
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    if let Some(io_err) = self.take_underlying_io_error() {
                        return Err(BamError::Io(io_err));
                    }
                    return Err(BamError::InvalidGzip(err.to_string()));
                }
            }
        }
    }

    fn take_underlying_io_error(&mut self) -> Option<io::Error> {
        self.decoder.get_mut().get_mut().io_error.take()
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
        let buffered = self.decoder.into_inner();
        let tail_reader = buffered.into_inner();
        tail_reader.has_bgzf_eof()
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

        let prefixed = PrefixedBgzfReader::new(reader, prefix, filled);
        let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, prefixed);
        let decoder = MultiGzDecoder::new(buffered);
        let mut stream = BamStream {
            decoder,
            decompressed_bytes: 0,
            max_decompressed_bytes: limits.max_decompressed_bytes,
        };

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

    #[test]
    fn prefixed_bgzf_reader_tracks_rolling_window_across_arbitrary_chunks() {
        let mut payload = vec![0xAAu8; 50];
        payload.extend_from_slice(&BGZF_EOF_BLOCK);

        for chunk_size in [1usize, 3, 7, 13, 28, 29, 64, 256] {
            let mut slice = payload.as_slice();
            let (prefix, filled) = read_prefix_four(&mut slice).unwrap();
            let mut reader = PrefixedBgzfReader::new(slice, prefix, filled);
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
        let mut short_reader = PrefixedBgzfReader::new(short_slice, prefix, filled);
        let mut buf = [0u8; 64];
        while short_reader.read(&mut buf).unwrap() > 0 {}
        assert!(!short_reader.has_bgzf_eof());
    }
}
