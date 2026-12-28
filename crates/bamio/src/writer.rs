//! Streaming pure-Rust SAMv1 §4.1 BGZF & §4.2 binary BAM writer.
//!
//! Delegates BGZF block framing and optional deterministic parallel deflation to
//! `moonwater-bgzf` (`#![forbid(unsafe_code)]`, `MTIME = 0`, `XFL = 0`, `OS = 255`,
//! 65,280-byte chunking, and canonical 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK`).

use std::io::Write;

pub use moonwater_bgzf::{BgzfWriter, DEFAULT_COMPRESSION_LEVEL};

use crate::error::BamError;
use crate::record::BamRecordBuf;
use crate::ReferenceSeq;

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
    use std::io;

    use flate2::{Compression, Crc};
    use moonwater_bgzf::{BGZF_EOF_BLOCK, BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE};

    use super::*;
    use crate::{BamReader, Limits, PushBamDecoder};

    const BGZF_FRAMING_OVERHEAD: usize = 18 + 8;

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
