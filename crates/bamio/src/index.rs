//! Pure-Rust, `#![forbid(unsafe_code)]`, zero-new-crate SAMv1 §5.2 `.bai`,
//! Tabix `.tbi`, and CSIv1 `.csi` virtual-offset index readers and BGZF
//! random-access region slicers (ADR-0017 Pillar 5).
//!
//! Reuses solely the ADR-0004/ADR-0012 `flate2` (`miniz_oxide` + `crc32fast`)
//! boundary already present in `moonwater-bamio`.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom, Write};

use flate2::read::{DeflateDecoder, MultiGzDecoder};
use flate2::Crc;

use crate::record::{AuxIter, AuxValue, FLAG_UNMAPPED};
use crate::writer::{BgzfWriter, DEFAULT_COMPRESSION_LEVEL};
use crate::{BamError, BamHeader, Limits, ReferenceSeq};

/// Default maximum decompressed bytes allowed when loading a `.bai`/`.tbi`/`.csi` index (256 MiB).
pub const DEFAULT_MAX_INDEX_BYTES: usize = 256 * 1024 * 1024;

/// BGZF virtual file offset (`coffset << 16 | uoffset`, SAMv1 §4.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VirtualOffset(pub u64);

impl VirtualOffset {
    /// Construct a virtual offset from a 48-bit compressed block file offset and
    /// 16-bit uncompressed in-block byte offset.
    #[inline]
    pub const fn from_parts(coffset: u64, uoffset: u16) -> Self {
        Self((coffset << 16) | (uoffset as u64))
    }

    /// 0-based byte offset of the BGZF block start in the compressed file (`v >> 16`).
    #[inline]
    pub const fn coffset(self) -> u64 {
        self.0 >> 16
    }

    /// 0-based byte offset inside the inflated BGZF block (`v & 0xFFFF`).
    #[inline]
    pub const fn uoffset(self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }

    /// Raw 64-bit packed representation.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Half-open virtual-offset interval `[start, end)` in a BGZF-compressed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Chunk {
    pub start: VirtualOffset,
    pub end: VirtualOffset,
}

/// Reference-level summary metadata stored in the SAMv1 / CSIv1 pseudo-bin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefMeta {
    pub unplaced_start: VirtualOffset,
    pub unplaced_end: VirtualOffset,
    pub mapped_count: u64,
    pub unmapped_count: u64,
}

/// One bin inside a `.bai` or `.tbi` reference index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaiBin {
    pub bin: u32,
    pub chunks: Vec<Chunk>,
}

/// One reference entry inside a `.bai` or `.tbi` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaiRefIndex {
    pub bins: HashMap<u32, Vec<Chunk>>,
    pub ioffset: Vec<VirtualOffset>,
    pub meta: Option<RefMeta>,
}

/// One bin inside a `.csi` reference index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsiBin {
    pub loffset: VirtualOffset,
    pub chunks: Vec<Chunk>,
}

/// One reference entry inside a `.csi` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsiRefIndex {
    pub bins: HashMap<u32, CsiBin>,
    pub meta: Option<RefMeta>,
}

/// Tabix column & coordinate-system metadata (used by both `.tbi` and Tabix-in-`.csi`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabixHeader {
    pub format: i32,
    pub col_seq: i32,
    pub col_beg: i32,
    pub col_end: i32,
    pub meta: u8,
    pub skip: u32,
    pub names: Vec<String>,
    pub name_to_id: HashMap<String, usize>,
}

impl TabixHeader {
    /// Tabix format preset (`format & 0xFFFF`: `0` = generic, `1` = SAM, `2` = VCF).
    #[inline]
    pub const fn preset(&self) -> i32 {
        self.format & 0xFFFF
    }

    /// Returns `true` if coordinates are 0-based half-open (e.g. BED: `format & 0x10000 != 0`).
    #[inline]
    pub const fn is_zero_based(&self) -> bool {
        (self.format & 0x10000) != 0
    }
}

/// Parsed SAMv1 §5.2 `.bai` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaiIndex {
    pub references: Vec<BaiRefIndex>,
    pub n_no_coor: Option<u64>,
}

/// Parsed Tabix `.tbi` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TbiIndex {
    pub header: TabixHeader,
    pub references: Vec<BaiRefIndex>,
    pub n_no_coor: Option<u64>,
}

/// Parsed CSIv1 `.csi` index (supports both BAM `.csi` and Tabix-in-`.csi`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsiIndex {
    pub min_shift: i32,
    pub depth: i32,
    pub aux: Vec<u8>,
    pub tabix_header: Option<TabixHeader>,
    pub references: Vec<CsiRefIndex>,
    pub n_no_coor: Option<u64>,
}

/// Auto-detected genomic binary index parsed by magic bytes (no filename guessing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenomicIndex {
    Bai(BaiIndex),
    Tbi(TbiIndex),
    Csi(CsiIndex),
}

/// Structured error produced by `.bai`/`.tbi`/`.csi` parsing or indexed BGZF slicing.
#[derive(Debug)]
pub enum IndexError {
    /// Unrecognized index magic bytes.
    InvalidMagic(String),
    /// Malformed or truncated binary index structure.
    InvalidFormat(String),
    /// Index decompressed payload exceeded `max_index_bytes`.
    IndexTooLarge { limit: usize },
    /// Requested chromosome does not exist in the index or BAM header.
    UnknownChrom { chrom: String },
    /// Invalid region bounds (`start >= end`).
    InvalidRegion(String),
    /// Malformed BGZF block header, CRC32 mismatch, ISIZE mismatch, or invalid virtual offset.
    InvalidBgzf(String),
    /// Underlying BAM error during indexed BAM slicing.
    Bam(BamError),
    /// Underlying I/O error.
    Io(io::Error),
}

impl IndexError {
    pub fn is_limit(&self) -> bool {
        match self {
            IndexError::IndexTooLarge { .. } => true,
            IndexError::Bam(err) => err.is_limit(),
            _ => false,
        }
    }

    pub fn is_io(&self) -> bool {
        match self {
            IndexError::Io(_) => true,
            IndexError::Bam(err) => matches!(err, BamError::Io(_)),
            _ => false,
        }
    }
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IndexError::InvalidMagic(msg) => write!(f, "invalid index magic: {msg}"),
            IndexError::InvalidFormat(msg) => write!(f, "invalid index format: {msg}"),
            IndexError::IndexTooLarge { limit } => {
                write!(
                    f,
                    "index exceeds maximum decompressed size of {limit} bytes"
                )
            }
            IndexError::UnknownChrom { chrom } => {
                write!(f, "chromosome `{chrom}` not found in index")
            }
            IndexError::InvalidRegion(msg) => write!(f, "invalid region: {msg}"),
            IndexError::InvalidBgzf(msg) => write!(f, "invalid BGZF block: {msg}"),
            IndexError::Bam(err) => write!(f, "BAM error: {err}"),
            IndexError::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for IndexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IndexError::Bam(err) => Some(err),
            IndexError::Io(err) => Some(err),
            _ => None,
        }
    }
}

/// Compute the CSIv1 / SAMv1 §5.3 metadata pseudo-bin ID for a given `depth`
/// (`37450` when `depth == 5`).
#[inline]
pub const fn meta_bin_id(depth: i32) -> u32 {
    (((1u64 << (3 * depth as u32 + 3)) - 1) / 7 + 1) as u32
}

/// Exact generalized CSIv1 §3 `reg2bins(beg, end, min_shift, depth)` for a
/// 0-based half-open interval `[beg, end)`.
///
/// With `min_shift = 14, depth = 5`, this reproduces SAMv1 §5.3 / Tabix §2
/// `reg2bins` identically (`0`, `1..=8`, `9..=72`, `73..=584`, `585..=4680`,
/// `4681..=37448`).
pub fn reg2bins(beg: u64, end: u64, min_shift: i32, depth: i32) -> Vec<u32> {
    if beg >= end {
        return Vec::new();
    }
    let shift_top = (min_shift + depth * 3) as u32;
    let max_pos = 1u64 << shift_top;
    if beg >= max_pos {
        return Vec::new();
    }
    let end_inc = (end - 1).min(max_pos - 1);
    let mut bins = Vec::new();
    let mut t: u64 = 0;
    let mut s = shift_top;
    for l in 0..=(depth as u32) {
        let b0 = t + (beg >> s);
        let b1 = t + (end_inc >> s);
        for b in b0..=b1 {
            bins.push(b as u32);
        }
        t += 1u64 << (l * 3);
        s = s.saturating_sub(3);
    }
    bins
}

/// Sort and coalesce overlapping or adjacent virtual-offset chunks so every
/// BGZF record in the queried region is visited at most once in file order.
pub fn merge_chunks(mut chunks: Vec<Chunk>) -> Vec<Chunk> {
    chunks.retain(|c| c.start < c.end);
    if chunks.len() <= 1 {
        return chunks;
    }
    chunks.sort_unstable();
    let mut merged: Vec<Chunk> = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        if let Some(last) = merged.last_mut() {
            if chunk.start <= last.end {
                if chunk.end > last.end {
                    last.end = chunk.end;
                }
                continue;
            }
        }
        merged.push(chunk);
    }
    merged
}

struct ByteCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_exact(&mut self, n: usize, label: &str) -> Result<&'a [u8], IndexError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| IndexError::InvalidFormat(format!("offset overflow reading {label}")))?;
        let slice = self.bytes.get(self.pos..end).ok_or_else(|| {
            IndexError::InvalidFormat(format!("unexpected EOF while reading {label}"))
        })?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u32(&mut self, label: &str) -> Result<u32, IndexError> {
        let b = self.read_exact(4, label)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self, label: &str) -> Result<i32, IndexError> {
        let b = self.read_exact(4, label)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self, label: &str) -> Result<u64, IndexError> {
        let b = self.read_exact(8, label)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

fn inflate_index_bytes(raw: &[u8], max_bytes: usize) -> Result<Vec<u8>, IndexError> {
    if raw.len() < 2 || raw[0] != 0x1f || raw[1] != 0x8b {
        return Err(IndexError::InvalidMagic(
            "expected BGZF/gzip compressed `.tbi` or `.csi` index".to_string(),
        ));
    }
    let mut decoder = MultiGzDecoder::new(raw);
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| IndexError::InvalidFormat(format!("failed to inflate BGZF index: {e}")))?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(IndexError::IndexTooLarge { limit: max_bytes });
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn parse_tabix_header_fields(
    cur: &mut ByteCursor<'_>,
    expected_n_ref: usize,
) -> Result<TabixHeader, IndexError> {
    let format = cur.read_i32("tabix format")?;
    let col_seq = cur.read_i32("tabix col_seq")?;
    let col_beg = cur.read_i32("tabix col_beg")?;
    let col_end = cur.read_i32("tabix col_end")?;
    let meta_i32 = cur.read_i32("tabix meta")?;
    let skip_i32 = cur.read_i32("tabix skip")?;
    let l_nm_i32 = cur.read_i32("tabix l_nm")?;

    if !(0..=255).contains(&meta_i32) {
        return Err(IndexError::InvalidFormat(format!(
            "invalid tabix meta char code {meta_i32}"
        )));
    }
    if skip_i32 < 0 {
        return Err(IndexError::InvalidFormat(format!(
            "negative tabix skip count {skip_i32}"
        )));
    }
    if l_nm_i32 < 0 {
        return Err(IndexError::InvalidFormat(format!(
            "negative tabix names byte length {l_nm_i32}"
        )));
    }
    let names_raw = cur.read_exact(l_nm_i32 as usize, "tabix sequence names")?;
    let mut names = Vec::with_capacity(expected_n_ref.min(4096));
    let mut name_to_id = HashMap::with_capacity(expected_n_ref.min(4096));
    if !names_raw.is_empty() {
        let mut start = 0usize;
        for (i, &b) in names_raw.iter().enumerate() {
            if b == 0 {
                let name = std::str::from_utf8(&names_raw[start..i])
                    .map_err(|_| {
                        IndexError::InvalidFormat(
                            "non-UTF-8 contig name in tabix header".to_string(),
                        )
                    })?
                    .to_string();
                let id = names.len();
                name_to_id.insert(name.clone(), id);
                names.push(name);
                start = i + 1;
            }
        }
        if start != names_raw.len() {
            return Err(IndexError::InvalidFormat(
                "tabix names block missing trailing NUL terminator".to_string(),
            ));
        }
    }
    if expected_n_ref != 0 && names.len() != expected_n_ref {
        return Err(IndexError::InvalidFormat(format!(
            "tabix header lists {} sequence names, expected {expected_n_ref}",
            names.len()
        )));
    }
    Ok(TabixHeader {
        format,
        col_seq,
        col_beg,
        col_end,
        meta: meta_i32 as u8,
        skip: skip_i32 as u32,
        names,
        name_to_id,
    })
}

fn parse_bai_refs(cur: &mut ByteCursor<'_>, n_ref: usize) -> Result<Vec<BaiRefIndex>, IndexError> {
    let meta_bin = meta_bin_id(5);
    let mut refs = Vec::with_capacity(n_ref.min(4096));
    for ref_idx in 0..n_ref {
        let n_bin = cur.read_i32("n_bin")?;
        if n_bin < 0 {
            return Err(IndexError::InvalidFormat(format!(
                "negative n_bin ({n_bin}) for reference {ref_idx}"
            )));
        }
        let mut bins: HashMap<u32, Vec<Chunk>> = HashMap::with_capacity((n_bin as usize).min(4096));
        let mut meta = None;
        for _ in 0..(n_bin as usize) {
            let bin = cur.read_u32("bin id")?;
            let n_chunk = cur.read_i32("n_chunk")?;
            if n_chunk < 0 {
                return Err(IndexError::InvalidFormat(format!(
                    "negative n_chunk ({n_chunk}) in bin {bin}"
                )));
            }
            let mut chunks = Vec::with_capacity((n_chunk as usize).min(4096));
            for _ in 0..(n_chunk as usize) {
                let start = VirtualOffset(cur.read_u64("chunk_beg")?);
                let end = VirtualOffset(cur.read_u64("chunk_end")?);
                chunks.push(Chunk { start, end });
            }
            if bin == meta_bin && chunks.len() == 2 {
                meta = Some(RefMeta {
                    unplaced_start: chunks[0].start,
                    unplaced_end: chunks[0].end,
                    mapped_count: chunks[1].start.raw(),
                    unmapped_count: chunks[1].end.raw(),
                });
            } else if bin != meta_bin {
                bins.insert(bin, chunks);
            }
        }
        let n_intv = cur.read_i32("n_intv")?;
        if n_intv < 0 {
            return Err(IndexError::InvalidFormat(format!(
                "negative n_intv ({n_intv}) for reference {ref_idx}"
            )));
        }
        let mut ioffset = Vec::with_capacity((n_intv as usize).min(65536));
        for _ in 0..(n_intv as usize) {
            ioffset.push(VirtualOffset(cur.read_u64("ioffset")?));
        }
        refs.push(BaiRefIndex {
            bins,
            ioffset,
            meta,
        });
    }
    Ok(refs)
}

fn query_bai_ref(ref_idx: &BaiRefIndex, beg: u64, end: u64) -> Vec<Chunk> {
    if beg >= end {
        return Vec::new();
    }
    // Linear index lower bound (16 KiB windows, shift 14).
    let min_offset = if ref_idx.ioffset.is_empty() {
        VirtualOffset(0)
    } else {
        let mut w = ((beg >> 14) as usize).min(ref_idx.ioffset.len() - 1);
        while w > 0 && ref_idx.ioffset[w].raw() == 0 {
            w -= 1;
        }
        ref_idx.ioffset[w]
    };

    let candidate_bins = reg2bins(beg, end, 14, 5);
    let mut chunks = Vec::new();
    for bin_id in candidate_bins {
        if let Some(bin_chunks) = ref_idx.bins.get(&bin_id) {
            for &chunk in bin_chunks {
                if chunk.end > min_offset {
                    chunks.push(chunk);
                }
            }
        }
    }
    merge_chunks(chunks)
}

impl BaiIndex {
    /// Parse a SAMv1 §5.2 `.bai` index from raw uncompressed bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, IndexError> {
        let mut cur = ByteCursor::new(bytes);
        let magic = cur.read_exact(4, "BAI magic")?;
        if magic != b"BAI\x01" {
            return Err(IndexError::InvalidMagic(
                "expected 4-byte magic `BAI\\x01`".to_string(),
            ));
        }
        let n_ref_i32 = cur.read_i32("n_ref")?;
        if n_ref_i32 < 0 {
            return Err(IndexError::InvalidFormat(format!(
                "negative n_ref ({n_ref_i32})"
            )));
        }
        let references = parse_bai_refs(&mut cur, n_ref_i32 as usize)?;
        let n_no_coor = if cur.remaining() >= 8 {
            Some(cur.read_u64("n_no_coor")?)
        } else {
            None
        };
        Ok(Self {
            references,
            n_no_coor,
        })
    }

    /// Query merged virtual-offset chunks overlapping `[beg, end)` on `ref_id`.
    pub fn query_chunks(&self, ref_id: usize, beg: u64, end: u64) -> Vec<Chunk> {
        let Some(ref_idx) = self.references.get(ref_id) else {
            return Vec::new();
        };
        query_bai_ref(ref_idx, beg, end)
    }
}

impl TbiIndex {
    /// Parse a BGZF-compressed Tabix `.tbi` index with default defensive limit.
    pub fn parse(raw_bgzf: &[u8]) -> Result<Self, IndexError> {
        Self::parse_with_limit(raw_bgzf, DEFAULT_MAX_INDEX_BYTES)
    }

    /// Parse a BGZF-compressed Tabix `.tbi` index with an explicit decompressed byte limit.
    pub fn parse_with_limit(raw_bgzf: &[u8], max_bytes: usize) -> Result<Self, IndexError> {
        let data = inflate_index_bytes(raw_bgzf, max_bytes)?;
        let mut cur = ByteCursor::new(&data);
        let magic = cur.read_exact(4, "TBI magic")?;
        if magic != b"TBI\x01" {
            return Err(IndexError::InvalidMagic(
                "expected 4-byte magic `TBI\\x01`".to_string(),
            ));
        }
        let n_ref_i32 = cur.read_i32("n_ref")?;
        if n_ref_i32 < 0 {
            return Err(IndexError::InvalidFormat(format!(
                "negative n_ref ({n_ref_i32})"
            )));
        }
        let n_ref = n_ref_i32 as usize;
        let header = parse_tabix_header_fields(&mut cur, n_ref)?;
        let references = parse_bai_refs(&mut cur, n_ref)?;
        let n_no_coor = if cur.remaining() >= 8 {
            Some(cur.read_u64("n_no_coor")?)
        } else {
            None
        };
        Ok(Self {
            header,
            references,
            n_no_coor,
        })
    }

    /// Query merged virtual-offset chunks overlapping `[beg, end)` on `chrom`.
    pub fn query_chunks(&self, chrom: &str, beg: u64, end: u64) -> Result<Vec<Chunk>, IndexError> {
        let Some(&ref_id) = self.header.name_to_id.get(chrom) else {
            return Err(IndexError::UnknownChrom {
                chrom: chrom.to_string(),
            });
        };
        Ok(query_bai_ref(&self.references[ref_id], beg, end))
    }
}

impl CsiIndex {
    /// Parse a BGZF-compressed CSIv1 `.csi` index with default defensive limit.
    pub fn parse(raw_bgzf: &[u8]) -> Result<Self, IndexError> {
        Self::parse_with_limit(raw_bgzf, DEFAULT_MAX_INDEX_BYTES)
    }

    /// Parse a BGZF-compressed CSIv1 `.csi` index with an explicit decompressed byte limit.
    pub fn parse_with_limit(raw_bgzf: &[u8], max_bytes: usize) -> Result<Self, IndexError> {
        let data = inflate_index_bytes(raw_bgzf, max_bytes)?;
        let mut cur = ByteCursor::new(&data);
        let magic = cur.read_exact(4, "CSI magic")?;
        if magic != b"CSI\x01" {
            return Err(IndexError::InvalidMagic(
                "expected 4-byte magic `CSI\\x01`".to_string(),
            ));
        }
        let min_shift = cur.read_i32("min_shift")?;
        let depth = cur.read_i32("depth")?;
        if !(1..=30).contains(&min_shift)
            || !(0..=10).contains(&depth)
            || min_shift + depth * 3 > 62
        {
            return Err(IndexError::InvalidFormat(format!(
                "unsupported CSI geometry min_shift={min_shift}, depth={depth}"
            )));
        }
        let l_aux = cur.read_i32("l_aux")?;
        if l_aux < 0 {
            return Err(IndexError::InvalidFormat(format!(
                "negative CSI l_aux ({l_aux})"
            )));
        }
        let aux = cur.read_exact(l_aux as usize, "CSI aux")?.to_vec();

        let n_ref_i32 = cur.read_i32("n_ref")?;
        if n_ref_i32 < 0 {
            return Err(IndexError::InvalidFormat(format!(
                "negative CSI n_ref ({n_ref_i32})"
            )));
        }
        let n_ref = n_ref_i32 as usize;

        // Parse optional Tabix-in-CSI auxiliary header (28 bytes + NUL-delimited names).
        let tabix_header = if aux.len() >= 28 {
            let mut aux_cur = ByteCursor::new(&aux);
            match parse_tabix_header_fields(&mut aux_cur, n_ref) {
                Ok(hdr) if aux_cur.remaining() == 0 => Some(hdr),
                _ => None,
            }
        } else {
            None
        };

        let meta_bin = meta_bin_id(depth);
        let mut references = Vec::with_capacity(n_ref.min(4096));
        for ref_idx in 0..n_ref {
            let n_bin = cur.read_i32("CSI n_bin")?;
            if n_bin < 0 {
                return Err(IndexError::InvalidFormat(format!(
                    "negative CSI n_bin ({n_bin}) for reference {ref_idx}"
                )));
            }
            let mut bins: HashMap<u32, CsiBin> = HashMap::with_capacity((n_bin as usize).min(4096));
            let mut meta = None;
            for _ in 0..(n_bin as usize) {
                let bin = cur.read_u32("CSI bin")?;
                let loffset = VirtualOffset(cur.read_u64("CSI loffset")?);
                let n_chunk = cur.read_i32("CSI n_chunk")?;
                if n_chunk < 0 {
                    return Err(IndexError::InvalidFormat(format!(
                        "negative CSI n_chunk ({n_chunk}) in bin {bin}"
                    )));
                }
                let mut chunks = Vec::with_capacity((n_chunk as usize).min(4096));
                for _ in 0..(n_chunk as usize) {
                    let start = VirtualOffset(cur.read_u64("CSI chunk_beg")?);
                    let end = VirtualOffset(cur.read_u64("CSI chunk_end")?);
                    chunks.push(Chunk { start, end });
                }
                if bin == meta_bin && chunks.len() == 2 {
                    meta = Some(RefMeta {
                        unplaced_start: chunks[0].start,
                        unplaced_end: chunks[0].end,
                        mapped_count: chunks[1].start.raw(),
                        unmapped_count: chunks[1].end.raw(),
                    });
                } else if bin != meta_bin {
                    bins.insert(bin, CsiBin { loffset, chunks });
                }
            }
            references.push(CsiRefIndex { bins, meta });
        }
        let n_no_coor = if cur.remaining() >= 8 {
            Some(cur.read_u64("CSI n_no_coor")?)
        } else {
            None
        };
        Ok(Self {
            min_shift,
            depth,
            aux,
            tabix_header,
            references,
            n_no_coor,
        })
    }

    /// Query merged virtual-offset chunks overlapping `[beg, end)` on `ref_id`.
    pub fn query_chunks_by_id(&self, ref_id: usize, beg: u64, end: u64) -> Vec<Chunk> {
        let Some(ref_idx) = self.references.get(ref_id) else {
            return Vec::new();
        };
        if beg >= end {
            return Vec::new();
        }
        let candidate_bins = reg2bins(beg, end, self.min_shift, self.depth);
        if candidate_bins.is_empty() {
            return Vec::new();
        }
        // Compute CSIv1 lower bound from the finest-level bin covering `beg`
        // (matching htslib's `min_off` scan across leaf & parent bins).
        let mut min_offset = VirtualOffset(0);
        let leaf_base = (((1u64 << (3 * self.depth as u32)) - 1) / 7) as u32;
        let leaf_bin = leaf_base.saturating_add((beg >> (self.min_shift as u32)) as u32);
        let mut probe = leaf_bin;
        loop {
            if let Some(b) = ref_idx.bins.get(&probe) {
                if b.loffset.raw() > 0 {
                    min_offset = b.loffset;
                    break;
                }
            }
            if probe == 0 {
                break;
            }
            probe = (probe - 1) >> 3;
        }

        let mut chunks = Vec::new();
        for bin_id in candidate_bins {
            if let Some(bin) = ref_idx.bins.get(&bin_id) {
                for &chunk in &bin.chunks {
                    if chunk.end > min_offset {
                        chunks.push(chunk);
                    }
                }
            }
        }
        merge_chunks(chunks)
    }

    /// Query merged virtual-offset chunks by chromosome name (requires Tabix-in-CSI `aux` header).
    pub fn query_chunks_by_name(
        &self,
        chrom: &str,
        beg: u64,
        end: u64,
    ) -> Result<Vec<Chunk>, IndexError> {
        let hdr = self.tabix_header.as_ref().ok_or_else(|| {
            IndexError::InvalidFormat(
                "CSI index does not carry a Tabix sequence-name header".to_string(),
            )
        })?;
        let Some(&ref_id) = hdr.name_to_id.get(chrom) else {
            return Err(IndexError::UnknownChrom {
                chrom: chrom.to_string(),
            });
        };
        Ok(self.query_chunks_by_id(ref_id, beg, end))
    }
}

impl GenomicIndex {
    /// Auto-detect and parse `.bai`, `.tbi`, or `.csi` strictly from magic bytes.
    pub fn parse(raw: &[u8]) -> Result<Self, IndexError> {
        Self::parse_with_limit(raw, DEFAULT_MAX_INDEX_BYTES)
    }

    /// Auto-detect and parse `.bai`, `.tbi`, or `.csi` with an explicit decompressed byte limit.
    pub fn parse_with_limit(raw: &[u8], max_bytes: usize) -> Result<Self, IndexError> {
        if raw.len() >= 4 && &raw[..4] == b"BAI\x01" {
            return Ok(GenomicIndex::Bai(BaiIndex::parse(raw)?));
        }
        if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
            let inflated = inflate_index_bytes(raw, max_bytes)?;
            if inflated.len() < 4 {
                return Err(IndexError::InvalidMagic(
                    "BGZF index shorter than 4-byte magic".to_string(),
                ));
            }
            return match &inflated[..4] {
                b"TBI\x01" => Ok(GenomicIndex::Tbi(TbiIndex::parse_with_limit(
                    raw, max_bytes,
                )?)),
                b"CSI\x01" => Ok(GenomicIndex::Csi(CsiIndex::parse_with_limit(
                    raw, max_bytes,
                )?)),
                _ => Err(IndexError::InvalidMagic(
                    "BGZF index does not begin with `TBI\\x01` or `CSI\\x01`".to_string(),
                )),
            };
        }
        Err(IndexError::InvalidMagic(
            "expected `.bai` (`BAI\\x01`) or BGZF-compressed `.tbi` / `.csi` index".to_string(),
        ))
    }
}

/// Pure-Rust BGZF random-access reader supporting exact SAMv1 §4.1.1 virtual-offset seeks.
///
/// Caches the currently inflated BGZF block so consecutive seeks within the
/// same BGZF block perform zero disk I/O and zero redundant DEFLATE work.
pub struct BgzfSeekReader<R: Read + Seek> {
    inner: R,
    block_coffset: u64,
    next_coffset: u64,
    block_data: Vec<u8>,
    block_pos: usize,
    has_block: bool,
    decompressed_total: u64,
    max_decompressed_bytes: u64,
    raw_block_buf: Vec<u8>,
}

impl<R: Read + Seek> BgzfSeekReader<R> {
    pub fn new(inner: R, max_decompressed_bytes: u64) -> Self {
        Self {
            inner,
            block_coffset: 0,
            next_coffset: 0,
            block_data: Vec::new(),
            block_pos: 0,
            has_block: false,
            decompressed_total: 0,
            max_decompressed_bytes,
            raw_block_buf: Vec::new(),
        }
    }

    /// Current BGZF virtual file offset.
    #[inline]
    pub fn virtual_offset(&self) -> VirtualOffset {
        if self.has_block && self.block_pos < self.block_data.len() {
            VirtualOffset::from_parts(self.block_coffset, self.block_pos as u16)
        } else {
            VirtualOffset::from_parts(self.next_coffset, 0)
        }
    }

    /// Seek to an exact BGZF virtual file offset (`coffset << 16 | uoffset`).
    pub fn seek_virtual(&mut self, offset: VirtualOffset) -> Result<(), IndexError> {
        let target_coffset = offset.coffset();
        let target_uoffset = usize::from(offset.uoffset());
        if self.has_block && self.block_coffset == target_coffset {
            if target_uoffset > self.block_data.len() {
                return Err(IndexError::InvalidBgzf(format!(
                    "virtual uoffset {target_uoffset} exceeds block length {} at coffset {target_coffset}",
                    self.block_data.len()
                )));
            }
            self.block_pos = target_uoffset;
            return Ok(());
        }
        self.inner
            .seek(SeekFrom::Start(target_coffset))
            .map_err(IndexError::Io)?;
        self.next_coffset = target_coffset;
        self.has_block = false;
        self.block_data.clear();
        self.block_pos = 0;

        if !self.load_next_block()? {
            if target_uoffset == 0 {
                return Ok(());
            }
            return Err(IndexError::InvalidBgzf(format!(
                "unexpected EOF seeking to virtual offset {:#x}",
                offset.raw()
            )));
        }
        if target_uoffset > self.block_data.len() {
            return Err(IndexError::InvalidBgzf(format!(
                "virtual uoffset {target_uoffset} exceeds block length {} at coffset {target_coffset}",
                self.block_data.len()
            )));
        }
        self.block_pos = target_uoffset;
        Ok(())
    }

    fn load_next_block(&mut self) -> Result<bool, IndexError> {
        loop {
            let coffset = self.next_coffset;
            let mut hdr = [0u8; 12];
            let mut got = 0usize;
            while got < 12 {
                let n = self.inner.read(&mut hdr[got..]).map_err(IndexError::Io)?;
                if n == 0 {
                    if got == 0 {
                        self.has_block = false;
                        self.block_data.clear();
                        self.block_pos = 0;
                        return Ok(false);
                    }
                    return Err(IndexError::InvalidBgzf(format!(
                        "truncated BGZF header at byte offset {coffset}"
                    )));
                }
                got += n;
            }
            if hdr[0] != 0x1f || hdr[1] != 0x8b || hdr[2] != 0x08 || (hdr[3] & 0x04) == 0 {
                return Err(IndexError::InvalidBgzf(format!(
                    "non-BGZF gzip header at byte offset {coffset}"
                )));
            }
            let xlen = u16::from_le_bytes([hdr[10], hdr[11]]) as usize;
            let mut extra = vec![0u8; xlen];
            self.inner.read_exact(&mut extra).map_err(|_| {
                IndexError::InvalidBgzf(format!("truncated BGZF XLEN at {coffset}"))
            })?;

            let mut bsize: Option<usize> = None;
            let mut ex = 0usize;
            while ex + 4 <= extra.len() {
                let si1 = extra[ex];
                let si2 = extra[ex + 1];
                let slen = u16::from_le_bytes([extra[ex + 2], extra[ex + 3]]) as usize;
                ex += 4;
                if ex + slen > extra.len() {
                    return Err(IndexError::InvalidBgzf(format!(
                        "truncated BGZF subfield at {coffset}"
                    )));
                }
                if si1 == b'B' && si2 == b'C' && slen == 2 {
                    bsize = Some(u16::from_le_bytes([extra[ex], extra[ex + 1]]) as usize + 1);
                }
                ex += slen;
            }
            let total_len = bsize.ok_or_else(|| {
                IndexError::InvalidBgzf(format!("missing BGZF BC subfield at {coffset}"))
            })?;
            let header_len = 12 + xlen;
            if total_len < header_len + 8 || total_len > 65_536 {
                return Err(IndexError::InvalidBgzf(format!(
                    "invalid BGZF BSIZE ({total_len}) at {coffset}"
                )));
            }
            let rest_len = total_len - header_len;
            self.raw_block_buf.resize(rest_len, 0);
            self.inner
                .read_exact(&mut self.raw_block_buf)
                .map_err(|_| {
                    IndexError::InvalidBgzf(format!("truncated BGZF payload at {coffset}"))
                })?;

            let cdata = &self.raw_block_buf[..rest_len - 8];
            let trailer = &self.raw_block_buf[rest_len - 8..];
            let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
            let expected_isize =
                u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]) as usize;
            if expected_isize > 65_536 {
                return Err(IndexError::InvalidBgzf(format!(
                    "BGZF ISIZE ({expected_isize}) exceeds 65536 at {coffset}"
                )));
            }

            self.block_data.clear();
            self.block_data.reserve(expected_isize);
            let mut inflater = DeflateDecoder::new(cdata);
            let mut tmp = [0u8; 16 * 1024];
            loop {
                let n = inflater.read(&mut tmp).map_err(|e| {
                    IndexError::InvalidBgzf(format!("BGZF DEFLATE error at {coffset}: {e}"))
                })?;
                if n == 0 {
                    break;
                }
                if self.block_data.len() + n > 65_536 {
                    return Err(IndexError::InvalidBgzf(format!(
                        "BGZF inflated block exceeds 65536 bytes at {coffset}"
                    )));
                }
                self.block_data.extend_from_slice(&tmp[..n]);
            }
            if self.block_data.len() != expected_isize {
                return Err(IndexError::InvalidBgzf(format!(
                    "BGZF ISIZE mismatch at {coffset}: header {expected_isize}, inflated {}",
                    self.block_data.len()
                )));
            }
            let mut crc = Crc::new();
            crc.update(&self.block_data);
            if crc.sum() != expected_crc {
                return Err(IndexError::InvalidBgzf(format!(
                    "BGZF CRC32 mismatch at {coffset}"
                )));
            }

            self.decompressed_total = self
                .decompressed_total
                .saturating_add(self.block_data.len() as u64);
            if self.decompressed_total > self.max_decompressed_bytes {
                return Err(IndexError::Bam(BamError::DecompressedTooLarge {
                    limit: self.max_decompressed_bytes,
                }));
            }

            self.block_coffset = coffset;
            self.next_coffset = coffset + total_len as u64;
            self.block_pos = 0;
            self.has_block = true;

            // Empty BGZF blocks (such as the 28-byte EOF marker) carry 0 bytes:
            // keep scanning if there are more blocks, or return true at 0-byte block
            // when seeking to it directly.
            if !self.block_data.is_empty() {
                return Ok(true);
            }
        }
    }

    /// Read exact bytes into `dst`, returning `Ok(true)` if all bytes were read,
    /// `Ok(false)` on clean EOF at byte 0, or an error on truncated read.
    fn read_exact_or_clean_eof(&mut self, dst: &mut [u8]) -> Result<bool, IndexError> {
        let mut filled = 0usize;
        while filled < dst.len() {
            if (!self.has_block || self.block_pos >= self.block_data.len())
                && !self.load_next_block()?
            {
                if filled == 0 {
                    return Ok(false);
                }
                return Err(IndexError::InvalidBgzf(
                    "unexpected EOF inside BGZF record".to_string(),
                ));
            }
            let avail = &self.block_data[self.block_pos..];
            let take = avail.len().min(dst.len() - filled);
            dst[filled..filled + take].copy_from_slice(&avail[..take]);
            self.block_pos += take;
            filled += take;
        }
        Ok(true)
    }

    fn read_exact(&mut self, dst: &mut [u8]) -> Result<(), IndexError> {
        if !self.read_exact_or_clean_eof(dst)? {
            return Err(IndexError::InvalidBgzf(
                "unexpected EOF inside BGZF stream".to_string(),
            ));
        }
        Ok(())
    }

    fn read_line_into(
        &mut self,
        out: &mut Vec<u8>,
        max_line_bytes: usize,
    ) -> Result<bool, IndexError> {
        out.clear();
        loop {
            if (!self.has_block || self.block_pos >= self.block_data.len())
                && !self.load_next_block()?
            {
                return Ok(!out.is_empty());
            }
            let avail = &self.block_data[self.block_pos..];
            let nl = avail.iter().position(|&b| b == b'\n');
            let take = match nl {
                Some(idx) => idx + 1,
                None => avail.len(),
            };
            if out.len().saturating_add(take) > max_line_bytes {
                return Err(IndexError::IndexTooLarge {
                    limit: max_line_bytes,
                });
            }
            out.extend_from_slice(&avail[..take]);
            self.block_pos += take;
            if nl.is_some() {
                return Ok(true);
            }
        }
    }
}

/// Summary report returned by [`slice_bam_region`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BamSliceReport {
    pub chunks_queried: u64,
    pub records_inspected: u64,
    pub records_emitted: u64,
}

/// Summary report returned by [`slice_tabix_region`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabixSliceReport {
    pub chunks_queried: u64,
    pub header_lines_emitted: u64,
    pub records_inspected: u64,
    pub records_emitted: u64,
}

fn read_bam_header_raw<R: Read + Seek>(
    bgzf: &mut BgzfSeekReader<R>,
    limits: &Limits,
) -> Result<(BamHeader, Vec<u8>), IndexError> {
    bgzf.seek_virtual(VirtualOffset(0))?;
    let mut raw_header = Vec::new();

    let mut magic = [0u8; 4];
    bgzf.read_exact(&mut magic)?;
    if &magic != b"BAM\x01" {
        return Err(IndexError::Bam(BamError::InvalidBamMagic(
            "decompressed stream does not start with BAM\\x01".to_string(),
        )));
    }
    raw_header.extend_from_slice(&magic);

    let mut u32_buf = [0u8; 4];
    bgzf.read_exact(&mut u32_buf)?;
    let l_text = u32::from_le_bytes(u32_buf);
    if u64::from(l_text) > limits.max_header_text_bytes as u64 {
        return Err(IndexError::Bam(BamError::HeaderTextTooLarge {
            limit: limits.max_header_text_bytes,
        }));
    }
    raw_header.extend_from_slice(&u32_buf);
    let text_start = raw_header.len();
    raw_header.resize(text_start + l_text as usize, 0);
    bgzf.read_exact(&mut raw_header[text_start..])?;
    let header_text = raw_header[text_start..].to_vec();

    bgzf.read_exact(&mut u32_buf)?;
    let n_ref = u32::from_le_bytes(u32_buf);
    if n_ref > limits.max_references {
        return Err(IndexError::Bam(BamError::TooManyReferences {
            limit: limits.max_references,
        }));
    }
    raw_header.extend_from_slice(&u32_buf);

    let mut references = Vec::with_capacity((n_ref as usize).min(4096));
    for _ in 0..n_ref {
        bgzf.read_exact(&mut u32_buf)?;
        let l_name = u32::from_le_bytes(u32_buf);
        if l_name < 2 {
            return Err(IndexError::Bam(BamError::InvalidRefName(
                "reference l_name must be >= 2".to_string(),
            )));
        }
        if u64::from(l_name) > limits.max_ref_name_bytes as u64 {
            return Err(IndexError::Bam(BamError::RefNameTooLong {
                limit: limits.max_ref_name_bytes,
            }));
        }
        raw_header.extend_from_slice(&u32_buf);
        let name_start = raw_header.len();
        raw_header.resize(name_start + l_name as usize, 0);
        bgzf.read_exact(&mut raw_header[name_start..])?;
        let name_bytes = &raw_header[name_start..];
        if name_bytes[name_bytes.len() - 1] != 0 {
            return Err(IndexError::Bam(BamError::InvalidRefName(
                "missing NUL terminator on reference name".to_string(),
            )));
        }
        let name = std::str::from_utf8(&name_bytes[..name_bytes.len() - 1])
            .map_err(|_| {
                IndexError::Bam(BamError::InvalidRefName(
                    "non-UTF-8 reference name".to_string(),
                ))
            })?
            .to_string();

        bgzf.read_exact(&mut u32_buf)?;
        let length = u32::from_le_bytes(u32_buf);
        raw_header.extend_from_slice(&u32_buf);
        references.push(ReferenceSeq { name, length });
    }

    let header = BamHeader {
        references,
        header_text_bytes: u64::from(l_text),
        sort_order: None,
        header_text: Some(header_text),
    };
    Ok((header, raw_header))
}

fn bam_record_ref_span(raw_rec: &[u8], record_index: u64) -> Result<(i32, i32, u64), IndexError> {
    if raw_rec.len() < 32 {
        return Err(IndexError::Bam(BamError::InvalidRecordFraming {
            record: record_index,
            message: "BAM record shorter than 32 bytes".to_string(),
        }));
    }
    let ref_id = i32::from_le_bytes([raw_rec[0], raw_rec[1], raw_rec[2], raw_rec[3]]);
    let pos = i32::from_le_bytes([raw_rec[4], raw_rec[5], raw_rec[6], raw_rec[7]]);
    let l_read_name = usize::from(raw_rec[8]);
    let n_cigar_op = usize::from(u16::from_le_bytes([raw_rec[12], raw_rec[13]]));
    let flag = u16::from_le_bytes([raw_rec[14], raw_rec[15]]);
    let l_seq = u32::from_le_bytes([raw_rec[16], raw_rec[17], raw_rec[18], raw_rec[19]]);

    let cigar_off = 32 + l_read_name;
    let cigar_end = cigar_off + n_cigar_op * 4;
    let seq_bytes = (l_seq as usize).div_ceil(2);
    let aux_off = cigar_end + seq_bytes + (l_seq as usize);
    if aux_off > raw_rec.len() {
        return Err(IndexError::Bam(BamError::InvalidRecordFraming {
            record: record_index,
            message: "BAM variable sections exceed block_size".to_string(),
        }));
    }

    if (flag & FLAG_UNMAPPED) != 0 || n_cigar_op == 0 {
        return Ok((ref_id, pos, 1));
    }

    // Check SAMv1 §4.2.2 CG:B,I long-CIGAR sentinel (`<l_seq>S <ref_len>N`).
    let mut ref_len: u64 = 0;
    let cigar_bytes = &raw_rec[cigar_off..cigar_end];
    if n_cigar_op == 2 && aux_off < raw_rec.len() {
        let w0 = u32::from_le_bytes([
            cigar_bytes[0],
            cigar_bytes[1],
            cigar_bytes[2],
            cigar_bytes[3],
        ]);
        let w1 = u32::from_le_bytes([
            cigar_bytes[4],
            cigar_bytes[5],
            cigar_bytes[6],
            cigar_bytes[7],
        ]);
        if (w0 & 0xF) == 4 && (w0 >> 4) == l_seq && (w1 & 0xF) == 3 {
            let mut found_cg = false;
            for field in AuxIter::new(&raw_rec[aux_off..], record_index) {
                let field = field.map_err(IndexError::Bam)?;
                if field.tag == *b"CG" {
                    if let AuxValue::ArrayU32(cg_bytes) = field.value {
                        let (chunks, _) = cg_bytes.as_chunks::<4>();
                        for &c in chunks {
                            let w = u32::from_le_bytes(c);
                            let op = w & 0xF;
                            if matches!(op, 0 | 2 | 3 | 7 | 8) {
                                ref_len += u64::from(w >> 4);
                            }
                        }
                        found_cg = true;
                        break;
                    }
                }
            }
            if found_cg {
                return Ok((ref_id, pos, ref_len.max(1)));
            }
        }
    }

    let (words, _) = cigar_bytes.as_chunks::<4>();
    for &w_bytes in words {
        let w = u32::from_le_bytes(w_bytes);
        let op = w & 0xF;
        if op > 8 {
            return Err(IndexError::Bam(BamError::InvalidCigarOp {
                record: record_index,
                op,
            }));
        }
        if matches!(op, 0 | 2 | 3 | 7 | 8) {
            ref_len += u64::from(w >> 4);
        }
    }
    Ok((ref_id, pos, ref_len.max(1)))
}

/// Slice a coordinate-sorted BGZF BAM file over a 0-based half-open genomic
/// interval `[beg, end)` (or whole chromosome when `span == None`) using a
/// `.bai` or BAM `.csi` index, emitting a valid deterministic BGZF BAM with
/// original header and trailing 28-byte BGZF EOF marker.
///
/// Only the BAM header at offset 0 and the compressed BGZF chunks returned by
/// the index are read from `bam_reader`.
pub fn slice_bam_region<R: Read + Seek, W: Write>(
    bam_reader: R,
    index: &GenomicIndex,
    chrom: &str,
    span: Option<(u64, u64)>,
    writer: W,
    limits: &Limits,
) -> Result<BamSliceReport, IndexError> {
    if limits.threads == 0 {
        return Err(IndexError::InvalidRegion(
            "threads must be >= 1".to_string(),
        ));
    }
    let mut bgzf = BgzfSeekReader::new(bam_reader, limits.max_decompressed_bytes);
    let (header, raw_header) = read_bam_header_raw(&mut bgzf, limits)?;

    let Some(ref_id) = header.references.iter().position(|r| r.name == chrom) else {
        return Err(IndexError::UnknownChrom {
            chrom: chrom.to_string(),
        });
    };
    let ref_len = u64::from(header.references[ref_id].length);
    let (beg, end) = match span {
        Some((s, e)) => {
            if s >= e {
                return Err(IndexError::InvalidRegion(format!(
                    "region start ({s}) must be < end ({e})"
                )));
            }
            (s, e)
        }
        None => (0, ref_len.max(1)),
    };

    let chunks = match index {
        GenomicIndex::Bai(bai) => bai.query_chunks(ref_id, beg, end),
        GenomicIndex::Csi(csi) => csi.query_chunks_by_id(ref_id, beg, end),
        GenomicIndex::Tbi(_) => {
            return Err(IndexError::InvalidFormat(
                "cannot slice a BAM file with a Tabix `.tbi` index (expected `.bai` or `.csi`)"
                    .to_string(),
            ));
        }
    };

    let mut out_bgzf = BgzfWriter::with_threads(writer, DEFAULT_COMPRESSION_LEVEL, limits.threads)
        .map_err(IndexError::Io)?;
    out_bgzf.write_all(&raw_header).map_err(IndexError::Io)?;

    let mut report = BamSliceReport {
        chunks_queried: chunks.len() as u64,
        records_inspected: 0,
        records_emitted: 0,
    };
    let mut raw_rec = Vec::new();
    let target_ref_i32 = ref_id as i32;

    for chunk in chunks {
        bgzf.seek_virtual(chunk.start)?;
        while bgzf.virtual_offset() < chunk.end {
            let mut sz_bytes = [0u8; 4];
            if !bgzf.read_exact_or_clean_eof(&mut sz_bytes)? {
                break;
            }
            let block_size = u32::from_le_bytes(sz_bytes) as usize;
            if block_size < 32 {
                return Err(IndexError::Bam(BamError::InvalidRecordFraming {
                    record: report.records_inspected,
                    message: format!("block_size ({block_size}) < 32"),
                }));
            }
            raw_rec.resize(block_size, 0);
            bgzf.read_exact(&mut raw_rec)?;
            let rec_idx = report.records_inspected;
            report.records_inspected += 1;

            let (rec_ref_id, rec_pos, rec_ref_len) = bam_record_ref_span(&raw_rec, rec_idx)?;
            if rec_ref_id != target_ref_i32 {
                if rec_ref_id < 0 || rec_ref_id > target_ref_i32 {
                    break;
                }
                continue;
            }
            if rec_pos < 0 {
                continue;
            }
            let rec_beg = rec_pos as u64;
            if rec_beg >= end {
                break;
            }
            let rec_end = rec_beg.saturating_add(rec_ref_len);
            if rec_end > beg {
                out_bgzf.write_all(&sz_bytes).map_err(IndexError::Io)?;
                out_bgzf.write_all(&raw_rec).map_err(IndexError::Io)?;
                report.records_emitted += 1;
            }
        }
    }

    out_bgzf.finish().map_err(IndexError::Io)?;
    Ok(report)
}

fn parse_tabix_record_coords<'a>(line: &'a [u8], hdr: &TabixHeader) -> Option<(&'a str, u64, u64)> {
    let trimmed = line
        .strip_suffix(b"\n")
        .unwrap_or(line)
        .strip_suffix(b"\r")
        .unwrap_or_else(|| line.strip_suffix(b"\n").unwrap_or(line));
    if trimmed.is_empty() || trimmed[0] == hdr.meta {
        return None;
    }
    let text = std::str::from_utf8(trimmed).ok()?;
    let cols: Vec<&str> = text.split('\t').collect();
    let seq_idx = usize::try_from(hdr.col_seq.checked_sub(1)?).ok()?;
    let beg_idx = usize::try_from(hdr.col_beg.checked_sub(1)?).ok()?;
    let chrom = *cols.get(seq_idx)?;
    let raw_beg = cols.get(beg_idx)?.parse::<u64>().ok()?;

    // VCF preset (preset == 2): 1-based POS, span from REF length or INFO/END.
    if hdr.preset() == 2 {
        if raw_beg == 0 {
            return None;
        }
        let start0 = raw_beg - 1;
        let ref_len = cols.get(3).map_or(1, |r| r.len() as u64).max(1);
        let mut end0 = start0.saturating_add(ref_len);
        if let Some(info) = cols.get(7) {
            for field in info.split(';') {
                if let Some(val) = field.strip_prefix("END=") {
                    if let Ok(info_end) = val.parse::<u64>() {
                        if info_end > end0 {
                            end0 = info_end;
                        }
                    }
                }
            }
        }
        return Some((chrom, start0, end0));
    }

    let start0 = if hdr.is_zero_based() {
        raw_beg
    } else {
        raw_beg.checked_sub(1)?
    };
    let end0 = if hdr.col_end > 0 {
        let end_idx = usize::try_from(hdr.col_end - 1).ok()?;
        cols.get(end_idx)?.parse::<u64>().ok()?
    } else {
        start0.saturating_add(1)
    };
    Some((chrom, start0, end0.max(start0.saturating_add(1))))
}

/// Slice a BGZF-compressed Tabix-indexed text file (`.vcf.gz`, `.bed.gz`,
/// `.gff.gz`, or generic TSV) over a 0-based half-open interval `[beg, end)`
/// (or whole chromosome when `span == None`) using a `.tbi` or Tabix-in-`.csi`
/// index, writing plain-text records (and optional leading header lines) to `writer`.
pub fn slice_tabix_region<R: Read + Seek, W: Write>(
    bgzf_reader: R,
    index: &GenomicIndex,
    chrom: &str,
    span: Option<(u64, u64)>,
    include_header: bool,
    mut writer: W,
    max_decompressed_bytes: u64,
) -> Result<TabixSliceReport, IndexError> {
    let (hdr, chunks, (beg, end)) = match index {
        GenomicIndex::Tbi(tbi) => {
            let (b, e) = match span {
                Some((s, e)) => {
                    if s >= e {
                        return Err(IndexError::InvalidRegion(format!(
                            "region start ({s}) must be < end ({e})"
                        )));
                    }
                    (s, e)
                }
                None => (0, 1u64 << 29),
            };
            let chunks = tbi.query_chunks(chrom, b, e)?;
            (&tbi.header, chunks, (b, e))
        }
        GenomicIndex::Csi(csi) => {
            let hdr = csi.tabix_header.as_ref().ok_or_else(|| {
                IndexError::InvalidFormat(
                    "CSI index does not carry Tabix metadata (use BAM slicing for BAM `.csi`)"
                        .to_string(),
                )
            })?;
            let max_pos = 1u64 << ((csi.min_shift + csi.depth * 3) as u32);
            let (b, e) = match span {
                Some((s, e)) => {
                    if s >= e {
                        return Err(IndexError::InvalidRegion(format!(
                            "region start ({s}) must be < end ({e})"
                        )));
                    }
                    (s, e)
                }
                None => (0, max_pos),
            };
            let chunks = csi.query_chunks_by_name(chrom, b, e)?;
            (hdr, chunks, (b, e))
        }
        GenomicIndex::Bai(_) => {
            return Err(IndexError::InvalidFormat(
                "cannot slice a Tabix text file with a `.bai` index (expected `.tbi` or Tabix `.csi`)"
                    .to_string(),
            ));
        }
    };

    let mut bgzf = BgzfSeekReader::new(bgzf_reader, max_decompressed_bytes);
    let mut report = TabixSliceReport {
        chunks_queried: chunks.len() as u64,
        header_lines_emitted: 0,
        records_inspected: 0,
        records_emitted: 0,
    };
    let mut line_buf = Vec::new();
    const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

    if include_header {
        bgzf.seek_virtual(VirtualOffset(0))?;
        let mut skipped = 0u32;
        while bgzf.read_line_into(&mut line_buf, MAX_LINE_BYTES)? {
            if skipped < hdr.skip {
                writer.write_all(&line_buf).map_err(IndexError::Io)?;
                report.header_lines_emitted += 1;
                skipped += 1;
                continue;
            }
            if !line_buf.is_empty() && line_buf[0] == hdr.meta {
                writer.write_all(&line_buf).map_err(IndexError::Io)?;
                report.header_lines_emitted += 1;
                continue;
            }
            break;
        }
    }

    for chunk in chunks {
        bgzf.seek_virtual(chunk.start)?;
        while bgzf.virtual_offset() < chunk.end {
            if !bgzf.read_line_into(&mut line_buf, MAX_LINE_BYTES)? {
                break;
            }
            report.records_inspected += 1;
            let Some((rec_chrom, rec_beg, rec_end)) = parse_tabix_record_coords(&line_buf, hdr)
            else {
                continue;
            };
            if rec_chrom != chrom {
                continue;
            }
            if rec_beg >= end {
                break;
            }
            if rec_end > beg {
                writer.write_all(&line_buf).map_err(IndexError::Io)?;
                report.records_emitted += 1;
            }
        }
    }

    writer.flush().map_err(IndexError::Io)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reg2bins_matches_samv1_exact_levels_and_meta_bin() {
        assert_eq!(meta_bin_id(5), 37450);
        // Single base at position 0 -> bin 0, 1, 9, 73, 585, 4681
        assert_eq!(reg2bins(0, 1, 14, 5), vec![0, 1, 9, 73, 585, 4681]);
        // Boundary spanning 16384 -> leaf bins 4681 and 4682
        assert_eq!(
            reg2bins(16383, 16385, 14, 5),
            vec![0, 1, 9, 73, 585, 4681, 4682]
        );
        // Empty interval -> empty
        assert!(reg2bins(100, 100, 14, 5).is_empty());
    }

    #[test]
    fn merges_overlapping_and_adjacent_chunks_in_order() {
        let merged = merge_chunks(vec![
            Chunk {
                start: VirtualOffset(200),
                end: VirtualOffset(300),
            },
            Chunk {
                start: VirtualOffset(100),
                end: VirtualOffset(220),
            },
            Chunk {
                start: VirtualOffset(300),
                end: VirtualOffset(400),
            },
            Chunk {
                start: VirtualOffset(500),
                end: VirtualOffset(500),
            },
            Chunk {
                start: VirtualOffset(600),
                end: VirtualOffset(700),
            },
        ]);
        assert_eq!(
            merged,
            vec![
                Chunk {
                    start: VirtualOffset(100),
                    end: VirtualOffset(400),
                },
                Chunk {
                    start: VirtualOffset(600),
                    end: VirtualOffset(700),
                },
            ]
        );
    }

    #[test]
    fn rejects_invalid_index_magic_fail_closed() {
        assert!(matches!(
            GenomicIndex::parse(b"NOT_AN_INDEX"),
            Err(IndexError::InvalidMagic(_))
        ));
    }
}
