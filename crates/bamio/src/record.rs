//! Reusable BAM alignment record buffer, CIGAR decoder (including SAMv1 §4.2.2
//! `CG:B,I` long CIGARs), 4-bit sequence decoder, and zero-copy SAMv1 §4.2.4
//! auxiliary tag iterator.

use crate::error::BamError;

/// SAMv1 §1.4.2 bitwise FLAG constants.
pub const FLAG_PAIRED: u16 = 0x1;
pub const FLAG_PROPER_PAIR: u16 = 0x2;
pub const FLAG_UNMAPPED: u16 = 0x4;
pub const FLAG_MATE_UNMAPPED: u16 = 0x8;
pub const FLAG_REVERSE: u16 = 0x10;
pub const FLAG_MATE_REVERSE: u16 = 0x20;
pub const FLAG_READ1: u16 = 0x40;
pub const FLAG_READ2: u16 = 0x80;
pub const FLAG_SECONDARY: u16 = 0x100;
pub const FLAG_QC_FAIL: u16 = 0x200;
pub const FLAG_DUPLICATE: u16 = 0x400;
pub const FLAG_SUPPLEMENTARY: u16 = 0x800;

/// SAMv1 §4.2 4-bit sequence nibble lookup table (`[0..16]` -> ASCII IUPAC base).
pub const SEQ_DECODE_TABLE: [u8; 16] = *b"=ACMGRSVTWYHKDBN";

/// SAMv1 §4.2 CIGAR operation code (`0..=8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CigarOp {
    /// `M` (0): alignment match (sequence match or mismatch).
    Match = 0,
    /// `I` (1): insertion to the reference.
    Ins = 1,
    /// `D` (2): deletion from the reference.
    Del = 2,
    /// `N` (3): skipped region from the reference.
    RefSkip = 3,
    /// `S` (4): soft clipping (clipped sequence present in `SEQ`).
    SoftClip = 4,
    /// `H` (5): hard clipping (clipped sequence not present in `SEQ`).
    HardClip = 5,
    /// `P` (6): padding (silent deletion from padded reference).
    Pad = 6,
    /// `=` (7): sequence match.
    Equal = 7,
    /// `X` (8): sequence mismatch.
    Diff = 8,
}

impl CigarOp {
    /// Decode a 4-bit SAMv1 CIGAR operation code (`0..=8`).
    #[inline]
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(CigarOp::Match),
            1 => Some(CigarOp::Ins),
            2 => Some(CigarOp::Del),
            3 => Some(CigarOp::RefSkip),
            4 => Some(CigarOp::SoftClip),
            5 => Some(CigarOp::HardClip),
            6 => Some(CigarOp::Pad),
            7 => Some(CigarOp::Equal),
            8 => Some(CigarOp::Diff),
            _ => None,
        }
    }

    /// Numeric SAMv1 CIGAR operation code (`0..=8`).
    #[inline]
    pub const fn code(self) -> u32 {
        self as u32
    }

    /// SAM character representation (`M`, `I`, `D`, `N`, `S`, `H`, `P`, `=`, `X`).
    #[inline]
    pub const fn as_char(self) -> char {
        match self {
            CigarOp::Match => 'M',
            CigarOp::Ins => 'I',
            CigarOp::Del => 'D',
            CigarOp::RefSkip => 'N',
            CigarOp::SoftClip => 'S',
            CigarOp::HardClip => 'H',
            CigarOp::Pad => 'P',
            CigarOp::Equal => '=',
            CigarOp::Diff => 'X',
        }
    }

    /// Returns `true` if this CIGAR operation consumes query (`SEQ`) bases (`M`, `I`, `S`, `=`, `X`).
    #[inline]
    pub const fn consumes_query(self) -> bool {
        matches!(
            self,
            CigarOp::Match | CigarOp::Ins | CigarOp::SoftClip | CigarOp::Equal | CigarOp::Diff
        )
    }

    /// Returns `true` if this CIGAR operation consumes reference bases (`M`, `D`, `N`, `=`, `X`).
    #[inline]
    pub const fn consumes_reference(self) -> bool {
        matches!(
            self,
            CigarOp::Match | CigarOp::Del | CigarOp::RefSkip | CigarOp::Equal | CigarOp::Diff
        )
    }
}

/// Decode a validated 32-bit SAMv1 CIGAR word into `(CigarOp, length)`.
///
/// Only called on words already verified to have `(word & 0xF) <= 8`.
#[inline]
fn decode_validated_cigar_word(word: u32) -> (CigarOp, u32) {
    let op = match word & 0xF {
        0 => CigarOp::Match,
        1 => CigarOp::Ins,
        2 => CigarOp::Del,
        3 => CigarOp::RefSkip,
        4 => CigarOp::SoftClip,
        5 => CigarOp::HardClip,
        6 => CigarOp::Pad,
        7 => CigarOp::Equal,
        _ => CigarOp::Diff,
    };
    (op, word >> 4)
}

/// Zero-allocation iterator over effective CIGAR operations `(CigarOp, u32)`,
/// transparently covering both inline BAM CIGAR words and SAMv1 §4.2.2
/// `CG:B,I` long-CIGAR auxiliary arrays.
#[derive(Debug, Clone)]
pub enum CigarOpsIter<'a> {
    Inline(std::slice::Iter<'a, u32>),
    LongCg(std::slice::Iter<'a, [u8; 4]>),
}

impl Iterator for CigarOpsIter<'_> {
    type Item = (CigarOp, u32);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            CigarOpsIter::Inline(it) => it.next().map(|&w| decode_validated_cigar_word(w)),
            CigarOpsIter::LongCg(it) => it
                .next()
                .map(|&chunk| decode_validated_cigar_word(u32::from_le_bytes(chunk))),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            CigarOpsIter::Inline(it) => it.size_hint(),
            CigarOpsIter::LongCg(it) => it.size_hint(),
        }
    }
}

impl ExactSizeIterator for CigarOpsIter<'_> {}

/// Typed SAMv1 §4.2.4 auxiliary tag value borrowed directly from [`BamRecordBuf`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AuxValue<'a> {
    /// `A`: single printable ASCII character.
    Char(u8),
    /// `c`, `C`, `s`, `S`, `i`, or `I`: signed or unsigned integer promoted losslessly to `i64`.
    Int(i64),
    /// `f`: 32-bit IEEE 754 floating-point scalar.
    Float(f32),
    /// `Z`: NUL-terminated string bytes (excluding trailing NUL).
    String(&'a [u8]),
    /// `H`: NUL-terminated hex byte-array string (excluding trailing NUL).
    Hex(&'a [u8]),
    /// `B:c`: raw little-endian `i8` array bytes (1 byte/element).
    ArrayI8(&'a [u8]),
    /// `B:C`: `u8` array bytes (1 byte/element, e.g. `ML:B:C` modification probabilities).
    ArrayU8(&'a [u8]),
    /// `B:s`: raw little-endian `i16` array bytes (2 bytes/element).
    ArrayI16(&'a [u8]),
    /// `B:S`: raw little-endian `u16` array bytes (2 bytes/element).
    ArrayU16(&'a [u8]),
    /// `B:i`: raw little-endian `i32` array bytes (4 bytes/element).
    ArrayI32(&'a [u8]),
    /// `B:I`: raw little-endian `u32` array bytes (4 bytes/element, e.g. `CG:B:I`).
    ArrayU32(&'a [u8]),
    /// `B:f`: raw little-endian `f32` array bytes (4 bytes/element).
    ArrayF32(&'a [u8]),
}

impl<'a> AuxValue<'a> {
    /// Return UTF-8 string view for `AuxValue::String` if valid UTF-8.
    #[inline]
    pub fn as_str(&self) -> Option<&'a str> {
        match self {
            AuxValue::String(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    /// Return raw byte slice for `AuxValue::String` or `AuxValue::Hex`.
    #[inline]
    pub fn as_bytes(&self) -> Option<&'a [u8]> {
        match self {
            AuxValue::String(b) | AuxValue::Hex(b) => Some(b),
            _ => None,
        }
    }

    /// Return `&[u8]` slice directly for `AuxValue::ArrayU8` (`B:C`).
    #[inline]
    pub fn as_u8_array(&self) -> Option<&'a [u8]> {
        match self {
            AuxValue::ArrayU8(b) => Some(b),
            _ => None,
        }
    }

    /// Return an iterator over decoded `i8` elements for `AuxValue::ArrayI8` (`B:c`).
    #[inline]
    pub fn iter_i8(&self) -> Option<impl ExactSizeIterator<Item = i8> + 'a> {
        match self {
            AuxValue::ArrayI8(b) => Some(b.iter().map(|&v| v as i8)),
            _ => None,
        }
    }

    /// Return an iterator over decoded `i16` elements for `AuxValue::ArrayI16` (`B:s`).
    #[inline]
    pub fn iter_i16(&self) -> Option<impl ExactSizeIterator<Item = i16> + 'a> {
        match self {
            AuxValue::ArrayI16(b) => {
                Some(b.as_chunks::<2>().0.iter().map(|&c| i16::from_le_bytes(c)))
            }
            _ => None,
        }
    }

    /// Return an iterator over decoded `u16` elements for `AuxValue::ArrayU16` (`B:S`).
    #[inline]
    pub fn iter_u16(&self) -> Option<impl ExactSizeIterator<Item = u16> + 'a> {
        match self {
            AuxValue::ArrayU16(b) => {
                Some(b.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)))
            }
            _ => None,
        }
    }

    /// Return an iterator over decoded `i32` elements for `AuxValue::ArrayI32` (`B:i`).
    #[inline]
    pub fn iter_i32(&self) -> Option<impl ExactSizeIterator<Item = i32> + 'a> {
        match self {
            AuxValue::ArrayI32(b) => {
                Some(b.as_chunks::<4>().0.iter().map(|&c| i32::from_le_bytes(c)))
            }
            _ => None,
        }
    }

    /// Return an iterator over decoded `u32` elements for `AuxValue::ArrayU32` (`B:I`).
    #[inline]
    pub fn iter_u32(&self) -> Option<impl ExactSizeIterator<Item = u32> + 'a> {
        match self {
            AuxValue::ArrayU32(b) => {
                Some(b.as_chunks::<4>().0.iter().map(|&c| u32::from_le_bytes(c)))
            }
            _ => None,
        }
    }

    /// Return an iterator over decoded `f32` elements for `AuxValue::ArrayF32` (`B:f`).
    #[inline]
    pub fn iter_f32(&self) -> Option<impl ExactSizeIterator<Item = f32> + 'a> {
        match self {
            AuxValue::ArrayF32(b) => {
                Some(b.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c)))
            }
            _ => None,
        }
    }
}

/// One parsed SAMv1 §4.2.4 auxiliary field (`TAG:TYPE:VALUE`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuxField<'a> {
    /// Two-byte ASCII tag identifier (for example `*b"MM"`, `*b"ML"`, `*b"CG"`, `*b"NM"`).
    pub tag: [u8; 2],
    /// Typed auxiliary value borrowed directly from [`BamRecordBuf`].
    pub value: AuxValue<'a>,
}

/// Zero-copy, bounds-checked iterator over SAMv1 §4.2.4 auxiliary fields in a BAM record.
#[derive(Debug, Clone)]
pub struct AuxIter<'a> {
    bytes: &'a [u8],
    pos: usize,
    record_index: u64,
}

impl<'a> AuxIter<'a> {
    pub(crate) fn new(bytes: &'a [u8], record_index: u64) -> Self {
        Self {
            bytes,
            pos: 0,
            record_index,
        }
    }

    #[inline]
    fn fail(&mut self) -> Option<Result<AuxField<'a>, BamError>> {
        self.pos = self.bytes.len();
        Some(Err(BamError::InvalidAuxData {
            record: self.record_index,
        }))
    }
}

impl<'a> Iterator for AuxIter<'a> {
    type Item = Result<AuxField<'a>, BamError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        let rem = self.bytes.len() - self.pos;
        if rem < 3 {
            return self.fail();
        }
        let tag = [self.bytes[self.pos], self.bytes[self.pos + 1]];
        let val_type = self.bytes[self.pos + 2];
        self.pos += 3;

        let value = match val_type {
            b'A' => {
                if self.bytes.len() - self.pos < 1 {
                    return self.fail();
                }
                let v = self.bytes[self.pos];
                self.pos += 1;
                AuxValue::Char(v)
            }
            b'c' => {
                if self.bytes.len() - self.pos < 1 {
                    return self.fail();
                }
                let v = self.bytes[self.pos] as i8;
                self.pos += 1;
                AuxValue::Int(i64::from(v))
            }
            b'C' => {
                if self.bytes.len() - self.pos < 1 {
                    return self.fail();
                }
                let v = self.bytes[self.pos];
                self.pos += 1;
                AuxValue::Int(i64::from(v))
            }
            b's' => {
                if self.bytes.len() - self.pos < 2 {
                    return self.fail();
                }
                let v = i16::from_le_bytes([self.bytes[self.pos], self.bytes[self.pos + 1]]);
                self.pos += 2;
                AuxValue::Int(i64::from(v))
            }
            b'S' => {
                if self.bytes.len() - self.pos < 2 {
                    return self.fail();
                }
                let v = u16::from_le_bytes([self.bytes[self.pos], self.bytes[self.pos + 1]]);
                self.pos += 2;
                AuxValue::Int(i64::from(v))
            }
            b'i' => {
                if self.bytes.len() - self.pos < 4 {
                    return self.fail();
                }
                let v = i32::from_le_bytes([
                    self.bytes[self.pos],
                    self.bytes[self.pos + 1],
                    self.bytes[self.pos + 2],
                    self.bytes[self.pos + 3],
                ]);
                self.pos += 4;
                AuxValue::Int(i64::from(v))
            }
            b'I' => {
                if self.bytes.len() - self.pos < 4 {
                    return self.fail();
                }
                let v = u32::from_le_bytes([
                    self.bytes[self.pos],
                    self.bytes[self.pos + 1],
                    self.bytes[self.pos + 2],
                    self.bytes[self.pos + 3],
                ]);
                self.pos += 4;
                AuxValue::Int(i64::from(v))
            }
            b'f' => {
                if self.bytes.len() - self.pos < 4 {
                    return self.fail();
                }
                let v = f32::from_le_bytes([
                    self.bytes[self.pos],
                    self.bytes[self.pos + 1],
                    self.bytes[self.pos + 2],
                    self.bytes[self.pos + 3],
                ]);
                self.pos += 4;
                AuxValue::Float(v)
            }
            b'Z' | b'H' => {
                let tail = &self.bytes[self.pos..];
                let Some(nul_rel) = tail.iter().position(|&b| b == 0) else {
                    return self.fail();
                };
                let slice = &tail[..nul_rel];
                self.pos += nul_rel + 1;
                if val_type == b'Z' {
                    AuxValue::String(slice)
                } else {
                    AuxValue::Hex(slice)
                }
            }
            b'B' => {
                if self.bytes.len() - self.pos < 5 {
                    return self.fail();
                }
                let subtype = self.bytes[self.pos];
                let count = u32::from_le_bytes([
                    self.bytes[self.pos + 1],
                    self.bytes[self.pos + 2],
                    self.bytes[self.pos + 3],
                    self.bytes[self.pos + 4],
                ]);
                self.pos += 5;
                let elem_size: usize = match subtype {
                    b'c' | b'C' => 1,
                    b's' | b'S' => 2,
                    b'i' | b'I' | b'f' => 4,
                    _ => return self.fail(),
                };
                let Some(count_usize) = usize::try_from(count).ok() else {
                    return self.fail();
                };
                let Some(payload_bytes) = count_usize.checked_mul(elem_size) else {
                    return self.fail();
                };
                if payload_bytes > self.bytes.len() - self.pos {
                    return self.fail();
                }
                let payload = &self.bytes[self.pos..self.pos + payload_bytes];
                self.pos += payload_bytes;
                match subtype {
                    b'c' => AuxValue::ArrayI8(payload),
                    b'C' => AuxValue::ArrayU8(payload),
                    b's' => AuxValue::ArrayI16(payload),
                    b'S' => AuxValue::ArrayU16(payload),
                    b'i' => AuxValue::ArrayI32(payload),
                    b'I' => AuxValue::ArrayU32(payload),
                    _ => AuxValue::ArrayF32(payload),
                }
            }
            _ => return self.fail(),
        };

        Some(Ok(AuxField { tag, value }))
    }
}

/// One raw SAMv1 §4.2.4 auxiliary field preserving exact serialized framing bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuxRawField<'a> {
    /// Two-byte ASCII tag identifier (e.g., `*b"RG"`, `*b"MM"`, `*b"CG"`).
    pub tag: [u8; 2],
    /// Raw SAMv1 §4.2.4 type byte (`A`, `c`, `C`, `s`, `S`, `i`, `I`, `f`, `Z`, `H`, `B`).
    pub val_type: u8,
    /// Exact serialized bytes `[tag[0], tag[1], val_type, payload...]` for lossless passthrough.
    pub raw: &'a [u8],
}

/// Zero-copy, bounds-checked iterator over raw serialized SAMv1 §4.2.4 auxiliary fields.
#[derive(Debug, Clone)]
pub struct AuxRawIter<'a> {
    bytes: &'a [u8],
    pos: usize,
    record_index: u64,
}

impl<'a> AuxRawIter<'a> {
    pub(crate) fn new(bytes: &'a [u8], record_index: u64) -> Self {
        Self {
            bytes,
            pos: 0,
            record_index,
        }
    }

    #[inline]
    fn fail(&mut self) -> Option<Result<AuxRawField<'a>, BamError>> {
        self.pos = self.bytes.len();
        Some(Err(BamError::InvalidAuxData {
            record: self.record_index,
        }))
    }
}

impl<'a> Iterator for AuxRawIter<'a> {
    type Item = Result<AuxRawField<'a>, BamError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        let start = self.pos;
        if self.bytes.len() - self.pos < 3 {
            return self.fail();
        }
        let tag = [self.bytes[self.pos], self.bytes[self.pos + 1]];
        let val_type = self.bytes[self.pos + 2];
        self.pos += 3;

        match val_type {
            b'A' | b'c' | b'C' => {
                if self.bytes.len() - self.pos < 1 {
                    return self.fail();
                }
                self.pos += 1;
            }
            b's' | b'S' => {
                if self.bytes.len() - self.pos < 2 {
                    return self.fail();
                }
                self.pos += 2;
            }
            b'i' | b'I' | b'f' => {
                if self.bytes.len() - self.pos < 4 {
                    return self.fail();
                }
                self.pos += 4;
            }
            b'Z' | b'H' => {
                let tail = &self.bytes[self.pos..];
                let Some(nul_rel) = tail.iter().position(|&b| b == 0) else {
                    return self.fail();
                };
                self.pos += nul_rel + 1;
            }
            b'B' => {
                if self.bytes.len() - self.pos < 5 {
                    return self.fail();
                }
                let subtype = self.bytes[self.pos];
                let count = u32::from_le_bytes([
                    self.bytes[self.pos + 1],
                    self.bytes[self.pos + 2],
                    self.bytes[self.pos + 3],
                    self.bytes[self.pos + 4],
                ]);
                self.pos += 5;
                let elem_size: usize = match subtype {
                    b'c' | b'C' => 1,
                    b's' | b'S' => 2,
                    b'i' | b'I' | b'f' => 4,
                    _ => return self.fail(),
                };
                let Some(count_usize) = usize::try_from(count).ok() else {
                    return self.fail();
                };
                let Some(payload_bytes) = count_usize.checked_mul(elem_size) else {
                    return self.fail();
                };
                if payload_bytes > self.bytes.len() - self.pos {
                    return self.fail();
                }
                self.pos += payload_bytes;
            }
            _ => return self.fail(),
        }

        Some(Ok(AuxRawField {
            tag,
            val_type,
            raw: &self.bytes[start..self.pos],
        }))
    }
}

/// Reusable BAM alignment record buffer populated by [`crate::BamReader::next_record`].
///
/// Reusing one `BamRecordBuf` across all records in a stream eliminates per-read
/// heap allocations in steady state.
#[derive(Debug, Clone)]
pub struct BamRecordBuf {
    pub(crate) record_index: u64,
    pub(crate) ref_id: i32,
    pub(crate) pos: i32,
    pub(crate) l_read_name: u8,
    pub(crate) mapq: u8,
    pub(crate) bin: u16,
    pub(crate) flag: u16,
    pub(crate) l_seq: u32,
    pub(crate) next_ref_id: i32,
    pub(crate) next_pos: i32,
    pub(crate) tlen: i32,
    pub(crate) read_name: [u8; 256],
    pub(crate) cigar: Vec<u32>,
    /// Contiguous reusable buffer storing `[seq_packed | qual_bytes | aux_bytes]`.
    pub(crate) data: Vec<u8>,
    pub(crate) qual_offset: usize,
    pub(crate) aux_offset: usize,
}

impl Default for BamRecordBuf {
    fn default() -> Self {
        Self::new()
    }
}

impl BamRecordBuf {
    /// Construct an empty reusable record buffer.
    pub fn new() -> Self {
        Self {
            record_index: 0,
            ref_id: -1,
            pos: -1,
            l_read_name: 0,
            mapq: 255,
            bin: 0,
            flag: 0,
            l_seq: 0,
            next_ref_id: -1,
            next_pos: -1,
            tlen: 0,
            read_name: [0u8; 256],
            cigar: Vec::new(),
            data: Vec::new(),
            qual_offset: 0,
            aux_offset: 0,
        }
    }

    /// 0-based index of this alignment record in the BAM stream.
    #[inline]
    pub const fn record_index(&self) -> u64 {
        self.record_index
    }

    /// 0-based reference sequence index (`-1` if unplaced).
    #[inline]
    pub const fn ref_id(&self) -> i32 {
        self.ref_id
    }

    /// 0-based leftmost mapping position (`-1` if unmapped without coordinate).
    #[inline]
    pub const fn pos(&self) -> i32 {
        self.pos
    }

    /// Mapping quality (`255` = unavailable per SAMv1).
    #[inline]
    pub const fn mapq(&self) -> u8 {
        self.mapq
    }

    /// BAI indexing bin.
    #[inline]
    pub const fn bin(&self) -> u16 {
        self.bin
    }

    /// Raw SAMv1 bitwise FLAG field.
    #[inline]
    pub const fn flag(&self) -> u16 {
        self.flag
    }

    /// Read sequence length (`0` permitted for `*`).
    #[inline]
    pub const fn l_seq(&self) -> u32 {
        self.l_seq
    }

    /// Mate / next-segment 0-based reference sequence index (`-1` if unplaced).
    #[inline]
    pub const fn next_ref_id(&self) -> i32 {
        self.next_ref_id
    }

    /// Mate / next-segment 0-based leftmost position (`-1` if unavailable).
    #[inline]
    pub const fn next_pos(&self) -> i32 {
        self.next_pos
    }

    /// Signed observed template length (`TLEN`).
    #[inline]
    pub const fn tlen(&self) -> i32 {
        self.tlen
    }

    /// Raw read name (`QNAME`) bytes excluding the trailing NUL terminator.
    #[inline]
    pub fn read_name_bytes(&self) -> &[u8] {
        let len = usize::from(self.l_read_name).saturating_sub(1);
        &self.read_name[..len]
    }

    /// `flag & 0x1 != 0`: template having multiple segments in sequencing.
    #[inline]
    pub const fn is_paired(&self) -> bool {
        (self.flag & FLAG_PAIRED) != 0
    }

    /// `flag & 0x2 != 0`: each segment properly aligned according to the aligner.
    #[inline]
    pub const fn is_proper_pair(&self) -> bool {
        (self.flag & FLAG_PROPER_PAIR) != 0
    }

    /// `flag & 0x4 != 0`: segment unmapped.
    #[inline]
    pub const fn is_unmapped(&self) -> bool {
        (self.flag & FLAG_UNMAPPED) != 0
    }

    /// `flag & 0x8 != 0`: next segment in the template unmapped.
    #[inline]
    pub const fn is_mate_unmapped(&self) -> bool {
        (self.flag & FLAG_MATE_UNMAPPED) != 0
    }

    /// `flag & 0x10 != 0`: SEQ being reverse complemented.
    #[inline]
    pub const fn is_reverse(&self) -> bool {
        (self.flag & FLAG_REVERSE) != 0
    }

    /// `flag & 0x20 != 0`: SEQ of the next segment in the template being reverse complemented.
    #[inline]
    pub const fn is_mate_reverse(&self) -> bool {
        (self.flag & FLAG_MATE_REVERSE) != 0
    }

    /// `flag & 0x40 != 0`: the first segment in the template.
    #[inline]
    pub const fn is_read1(&self) -> bool {
        (self.flag & FLAG_READ1) != 0
    }

    /// `flag & 0x80 != 0`: the last segment in the template.
    #[inline]
    pub const fn is_read2(&self) -> bool {
        (self.flag & FLAG_READ2) != 0
    }

    /// `flag & 0x100 != 0`: secondary alignment.
    #[inline]
    pub const fn is_secondary(&self) -> bool {
        (self.flag & FLAG_SECONDARY) != 0
    }

    /// `flag & 0x200 != 0`: not passing filters, such as platform/vendor quality controls.
    #[inline]
    pub const fn is_qc_fail(&self) -> bool {
        (self.flag & FLAG_QC_FAIL) != 0
    }

    /// `flag & 0x400 != 0`: PCR or optical duplicate.
    #[inline]
    pub const fn is_duplicate(&self) -> bool {
        (self.flag & FLAG_DUPLICATE) != 0
    }

    /// `flag & 0x800 != 0`: supplementary alignment.
    #[inline]
    pub const fn is_supplementary(&self) -> bool {
        (self.flag & FLAG_SUPPLEMENTARY) != 0
    }

    /// Neither secondary (`0x100`) nor supplementary (`0x800`).
    #[inline]
    pub const fn is_primary(&self) -> bool {
        (self.flag & (FLAG_SECONDARY | FLAG_SUPPLEMENTARY)) == 0
    }

    /// Inline 32-bit CIGAR words from the record header (`n_cigar_op` words),
    /// already validated to contain only operation codes `0..=8`.
    #[inline]
    pub fn cigar_words(&self) -> &[u32] {
        &self.cigar
    }

    /// Returns `true` if this record carries the SAMv1 §4.2.2 two-word sentinel
    /// CIGAR (`<l_seq>S <ref_len>N`) with non-empty auxiliary bytes that may
    /// contain a `CG:B,I` long-CIGAR array.
    #[inline]
    pub fn is_cg_sentinel(&self) -> bool {
        self.cigar.len() == 2
            && !self.aux_bytes().is_empty()
            && (self.cigar[0] & 0xF) == 4
            && (self.cigar[0] >> 4) == self.l_seq
            && (self.cigar[1] & 0xF) == 3
    }

    /// Return a zero-allocation iterator over the effective `(CigarOp, u32)`
    /// operations for this record, transparently resolving SAMv1 §4.2.2
    /// `CG:B,I` long CIGARs when present.
    ///
    /// Fails closed with [`BamError::InvalidAuxData`] if malformed auxiliary
    /// framing is encountered while scanning a `CG`-sentinel candidate, or
    /// [`BamError::InvalidCigarOp`] if a `CG:B,I` word has an operation code `> 8`.
    pub fn effective_cigar_ops(&self) -> Result<CigarOpsIter<'_>, BamError> {
        if self.is_cg_sentinel() {
            for field in self.aux_iter() {
                let field = field?;
                if field.tag == *b"CG" {
                    if let AuxValue::ArrayU32(raw_bytes) = field.value {
                        let (chunks, _) = raw_bytes.as_chunks::<4>();
                        for &chunk in chunks {
                            let word = u32::from_le_bytes(chunk);
                            let op = word & 0xF;
                            if op > 8 {
                                return Err(BamError::InvalidCigarOp {
                                    record: self.record_index,
                                    op,
                                });
                            }
                        }
                        return Ok(CigarOpsIter::LongCg(chunks.iter()));
                    }
                }
            }
        }
        Ok(CigarOpsIter::Inline(self.cigar.iter()))
    }

    /// Packed 4-bit SAMv1 sequence bytes (`(l_seq + 1) / 2` bytes; high nibble first).
    #[inline]
    pub fn seq_packed(&self) -> &[u8] {
        &self.data[..self.qual_offset]
    }

    /// Decode the 4-bit SAMv1 §4.2 sequence base at 0-based query index `i`
    /// into its ASCII IUPAC base (`=ACMGRSVTWYHKDBN`).
    ///
    /// Returns `b'N'` if `i >= self.l_seq() as usize`.
    #[inline]
    pub fn seq_base(&self, i: usize) -> u8 {
        if i >= self.l_seq as usize {
            return b'N';
        }
        let byte = self.data[i >> 1];
        let nibble = if (i & 1) == 0 { byte >> 4 } else { byte & 0x0F };
        SEQ_DECODE_TABLE[nibble as usize]
    }

    /// Raw Phred quality score bytes (`l_seq` bytes, without ASCII +33 offset;
    /// `0xFF` bytes denote unavailable quality scores `*`).
    #[inline]
    pub fn qual_bytes(&self) -> &[u8] {
        &self.data[self.qual_offset..self.aux_offset]
    }

    /// Raw SAMv1 §4.2.4 auxiliary data bytes at the end of the record.
    #[inline]
    pub fn aux_bytes(&self) -> &[u8] {
        &self.data[self.aux_offset..]
    }

    /// Iterate over typed SAMv1 §4.2.4 auxiliary fields with zero allocations
    /// and strict bounds checking.
    #[inline]
    pub fn aux_iter(&self) -> AuxIter<'_> {
        AuxIter::new(self.aux_bytes(), self.record_index)
    }

    /// Iterate over raw serialized SAMv1 §4.2.4 auxiliary fields for lossless
    /// tag filtering, stripping, or selective rewriting.
    #[inline]
    pub fn aux_raw_iter(&self) -> AuxRawIter<'_> {
        AuxRawIter::new(self.aux_bytes(), self.record_index)
    }
}
