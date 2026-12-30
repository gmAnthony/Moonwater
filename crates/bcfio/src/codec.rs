//! GA4GH BCFv2.2 binary record encoder and decoder (`#![forbid(unsafe_code)]`).

use std::fmt::Write as _;

use crate::error::BcfError;
use crate::header::{BcfHeader, TagType};

/// BCFv2.2 typed-value low-nibble type tags.
const TYPE_MISSING: u8 = 0;
const TYPE_INT8: u8 = 1;
const TYPE_INT16: u8 = 2;
const TYPE_INT32: u8 = 3;
const TYPE_FLOAT32: u8 = 5;
const TYPE_CHAR: u8 = 7;

/// BCFv2.2 missing and end-of-vector (EOV) sentinels.
pub const INT8_MISSING: i8 = i8::MIN; // -128 (0x80)
pub const INT8_EOV: i8 = i8::MIN + 1; // -127 (0x81)
pub const INT8_MIN_VALID: i32 = -120;
pub const INT8_MAX_VALID: i32 = 127;

pub const INT16_MISSING: i16 = i16::MIN; // -32768 (0x8000)
pub const INT16_EOV: i16 = i16::MIN + 1; // -32767 (0x8001)
pub const INT16_MIN_VALID: i32 = -32_760;
pub const INT16_MAX_VALID: i32 = 32_767;

pub const INT32_MISSING: i32 = i32::MIN; // -2147483648 (0x80000000)
pub const INT32_EOV: i32 = i32::MIN + 1; // -2147483647 (0x80000001)
pub const INT32_MIN_VALID: i32 = -2_147_483_640;
pub const INT32_MAX_VALID: i32 = i32::MAX;

/// BCFv2.2 quiet-NaN bit pattern for missing `float32` (`0x7F800001`).
pub const FLOAT_MISSING_BITS: u32 = 0x7F80_0001;
/// BCFv2.2 quiet-NaN bit pattern for end-of-vector `float32` (`0x7F800002`).
pub const FLOAT_EOV_BITS: u32 = 0x7F80_0002;

/// Reusable raw binary buffer for a single BCFv2.2 record (`shared` + `indiv`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BcfRecordBuf {
    /// Raw bytes of the shared site section (`l_shared` bytes, starting at `chrom`).
    pub shared: Vec<u8>,
    /// Raw bytes of the per-sample FORMAT/genotype section (`l_indiv` bytes).
    pub indiv: Vec<u8>,
}

impl BcfRecordBuf {
    /// Clear both buffers while preserving allocated capacity for streaming reuse.
    pub fn clear(&mut self) {
        self.shared.clear();
        self.indiv.clear();
    }
}

/// Metadata slice for a single BCF `FORMAT` field (borrowed indices into `rec.indiv`).
#[derive(Debug, Clone, Copy)]
struct FmtSliceMeta {
    ty: u8,
    per_sample_len: usize,
    elem_sz: usize,
    raw_start: usize,
    is_gt: bool,
}

type Span = (usize, usize);
type InfoRange = (Span, Option<Span>);

/// Single slot in the direct-mapped `f32` bit-pattern formatting cache.
#[derive(Debug, Clone, Copy, Default)]
struct F32CacheEntry {
    bits: u32,
    len: u8,
    bytes: [u8; 20],
}

const F32_CACHE_SIZE: usize = 256;

/// Reusable scratch buffers eliminating per-record heap allocations during
/// high-throughput BCFv2.2 encoding and decoding.
#[derive(Debug, Default)]
pub struct BcfCodecScratch {
    filter_ids: Vec<i32>,
    fmt_meta: Vec<FmtSliceMeta>,
    alt_ranges: Vec<Span>,
    info_ranges: Vec<InfoRange>,
    fids: Vec<Option<i32>>,
    ints: Vec<Option<i32>>,
    floats: Vec<u32>,
    fmt_key_ranges: Vec<(usize, usize)>,
    sample_ranges: Vec<(usize, usize)>,
    /// Flat `(offset, len)` table of per-sample colon-separated field slices:
    /// index `si * stride + fi` where `stride = fmt_key_ranges.len()`.
    sample_fields: Vec<(usize, usize)>,
    sample_field_counts: Vec<usize>,
    flat_gt: Vec<i32>,
    flat_int: Vec<Option<i32>>,
    flat_float: Vec<u32>,
    gt_tmp: Vec<i32>,
    str_slices: Vec<(usize, usize)>,
    /// Single-slot MRU caches verified against the active `BcfHeader` before use.
    last_chrom_id: Option<i32>,
    last_info_idx: Option<i32>,
    last_fmt_idx: Option<i32>,
    /// Direct-mapped cache of exact `f32::Display` byte representations keyed by raw `u32` bits.
    f32_cache: Vec<F32CacheEntry>,
    /// Reusable scratch string for cache-miss `f32::Display` formatting.
    float_tmp: String,
    /// Reusable byte buffer for `decode_record_to_vcf_line_with_scratch`.
    line_bytes: Vec<u8>,
}

impl BcfCodecScratch {
    /// Construct an empty reusable scratch pool.
    pub fn new() -> Self {
        Self::default()
    }
}

const DIGITS2: &[u8; 200] = b"\
0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

#[inline]
fn push_u32_bytes(out: &mut Vec<u8>, mut v: u32) {
    if v < 10 {
        out.push(b'0' + v as u8);
        return;
    }
    if v < 100 {
        let d = (v as usize) * 2;
        out.extend_from_slice(&[DIGITS2[d], DIGITS2[d + 1]]);
        return;
    }
    if v < 10_000 {
        let hi = (v / 100) as usize;
        let lo = (v % 100) as usize;
        let dl = lo * 2;
        if hi < 10 {
            out.extend_from_slice(&[b'0' + hi as u8, DIGITS2[dl], DIGITS2[dl + 1]]);
        } else {
            let dh = hi * 2;
            out.extend_from_slice(&[DIGITS2[dh], DIGITS2[dh + 1], DIGITS2[dl], DIGITS2[dl + 1]]);
        }
        return;
    }
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    while v >= 100 {
        let rem = (v % 100) as usize * 2;
        v /= 100;
        i -= 2;
        buf[i] = DIGITS2[rem];
        buf[i + 1] = DIGITS2[rem + 1];
    }
    if v < 10 {
        i -= 1;
        buf[i] = b'0' + v as u8;
    } else {
        let rem = (v as usize) * 2;
        i -= 2;
        buf[i] = DIGITS2[rem];
        buf[i + 1] = DIGITS2[rem + 1];
    }
    out.extend_from_slice(&buf[i..]);
}

#[inline]
fn push_u64_bytes(out: &mut Vec<u8>, mut v: u64) {
    if v <= u64::from(u32::MAX) {
        push_u32_bytes(out, v as u32);
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while v >= 100 {
        let rem = (v % 100) as usize * 2;
        v /= 100;
        i -= 2;
        buf[i] = DIGITS2[rem];
        buf[i + 1] = DIGITS2[rem + 1];
    }
    if v < 10 {
        i -= 1;
        buf[i] = b'0' + v as u8;
    } else {
        let rem = (v as usize) * 2;
        i -= 2;
        buf[i] = DIGITS2[rem];
        buf[i + 1] = DIGITS2[rem + 1];
    }
    out.extend_from_slice(&buf[i..]);
}

#[inline]
fn push_i64_bytes(out: &mut Vec<u8>, v: i64) {
    if v < 0 {
        out.push(b'-');
        push_u64_bytes(out, v.unsigned_abs());
    } else {
        push_u64_bytes(out, v as u64);
    }
}

#[inline]
fn push_i32_bytes(out: &mut Vec<u8>, v: i32) {
    if v < 0 {
        out.push(b'-');
        push_u32_bytes(out, v.unsigned_abs());
    } else {
        push_u32_bytes(out, v as u32);
    }
}

/// Cursor over a binary BCF record slice.
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
    record_index: u64,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8], record_index: u64) -> Self {
        Self {
            data,
            pos: 0,
            record_index,
        }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn err(&self, detail: impl Into<String>) -> BcfError {
        BcfError::InvalidRecord {
            record_index: self.record_index,
            detail: detail.into(),
        }
    }

    fn read_u8(&mut self) -> Result<u8, BcfError> {
        if self.pos >= self.data.len() {
            return Err(self.err("unexpected end of BCF record while reading u8"));
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_exact(&mut self, len: usize) -> Result<&'a [u8], BcfError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| self.err("BCF record offset overflow"))?;
        if end > self.data.len() {
            return Err(self.err(format!(
                "unexpected end of BCF record: needed {len} bytes, only {} remaining",
                self.remaining()
            )));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_i32_le(&mut self) -> Result<i32, BcfError> {
        let b = self.read_exact(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u32_le(&mut self) -> Result<u32, BcfError> {
        let b = self.read_exact(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Read a BCF typed-value header `(type_code, element_count)`.
    fn read_typed_header(&mut self) -> Result<(u8, usize), BcfError> {
        let bt = self.read_u8()?;
        let ty = bt & 0x0F;
        let len_nibble = (bt >> 4) as usize;
        let len = if len_nibble < 15 {
            len_nibble
        } else {
            let overflow = self.read_int_scalar()?;
            if overflow < 0 {
                return Err(self.err(format!(
                    "negative BCF typed-vector overflow length {overflow}"
                )));
            }
            overflow as usize
        };
        Ok((ty, len))
    }
}

fn is_reserved_int8_sentinel(v: i8) -> bool {
    (-126..=-121).contains(&v)
}

fn is_reserved_int16_sentinel(v: i16) -> bool {
    (-32_766..=-32_761).contains(&v)
}

fn is_reserved_int32_sentinel(v: i32) -> bool {
    (-2_147_483_646..=-2_147_483_641).contains(&v)
}

fn validate_vcf_token_bytes(
    raw: &[u8],
    forbid_whitespace: bool,
    extra_forbidden: Option<u8>,
    record_index: u64,
    field: &str,
) -> Result<(), BcfError> {
    for &b in raw {
        if b < 0x20 || b == 0x7F {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!("control character in BCF {field} string"),
            });
        }
        if forbid_whitespace && b == b' ' {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!("whitespace in BCF {field} string"),
            });
        }
        if Some(b) == extra_forbidden {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!("forbidden delimiter in BCF {field} string"),
            });
        }
    }
    Ok(())
}

impl<'a> Cursor<'a> {
    /// Read a single scalar integer typed value (used for overflow lengths and dictionary keys).
    fn read_int_scalar(&mut self) -> Result<i32, BcfError> {
        let bt = self.read_u8()?;
        let ty = bt & 0x0F;
        let len = (bt >> 4) as usize;
        if len != 1 {
            return Err(self.err(format!(
                "expected scalar integer (len=1) in BCF stream, got type={ty} len={len}"
            )));
        }
        match ty {
            TYPE_INT8 => {
                let v = self.read_u8()? as i8;
                if is_reserved_int8_sentinel(v) {
                    return Err(self.err(format!("reserved BCF INT8 sentinel {v}")));
                }
                Ok(v as i32)
            }
            TYPE_INT16 => {
                let b = self.read_exact(2)?;
                let v = i16::from_le_bytes([b[0], b[1]]);
                if is_reserved_int16_sentinel(v) {
                    return Err(self.err(format!("reserved BCF INT16 sentinel {v}")));
                }
                Ok(v as i32)
            }
            TYPE_INT32 => {
                let v = self.read_i32_le()?;
                if is_reserved_int32_sentinel(v) {
                    return Err(self.err(format!("reserved BCF INT32 sentinel {v}")));
                }
                Ok(v)
            }
            _ => Err(self.err(format!(
                "expected integer typed scalar (1/2/3), found type={ty}"
            ))),
        }
    }

    /// Read a typed `char` slice (ID, REF, ALT), rejecting control characters and spaces.
    fn read_typed_str(&mut self) -> Result<&'a str, BcfError> {
        let (ty, len) = self.read_typed_header()?;
        if ty == TYPE_MISSING && len == 0 {
            return Ok("");
        }
        if ty != TYPE_CHAR {
            return Err(self.err(format!("expected BCF char string (type=7), got type={ty}")));
        }
        let raw = self.read_exact(len)?;
        validate_vcf_token_bytes(raw, true, None, self.record_index, "header/allele")?;
        std::str::from_utf8(raw).map_err(|e| self.err(format!("non-UTF-8 BCF string: {e}")))
    }

    /// Read a typed integer vector into `out` (returns raw i32 values, skipping EOV).
    fn read_typed_int_vec(&mut self, out: &mut Vec<i32>) -> Result<(), BcfError> {
        out.clear();
        let (ty, len) = self.read_typed_header()?;
        if len == 0 || ty == TYPE_MISSING {
            return Ok(());
        }
        match ty {
            TYPE_INT8 => {
                let raw = self.read_exact(len)?;
                for &b in raw {
                    let v = b as i8;
                    if v == INT8_EOV {
                        break;
                    }
                    if is_reserved_int8_sentinel(v) {
                        return Err(self.err(format!("reserved BCF INT8 sentinel {v}")));
                    }
                    if v == INT8_MISSING {
                        out.push(INT32_MISSING);
                    } else {
                        out.push(v as i32);
                    }
                }
                Ok(())
            }
            TYPE_INT16 => {
                let bytes = len
                    .checked_mul(2)
                    .ok_or_else(|| self.err("int16 vector length overflow"))?;
                let raw = self.read_exact(bytes)?;
                for chunk in raw.as_chunks::<2>().0 {
                    let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                    if v == INT16_EOV {
                        break;
                    }
                    if is_reserved_int16_sentinel(v) {
                        return Err(self.err(format!("reserved BCF INT16 sentinel {v}")));
                    }
                    if v == INT16_MISSING {
                        out.push(INT32_MISSING);
                    } else {
                        out.push(v as i32);
                    }
                }
                Ok(())
            }
            TYPE_INT32 => {
                let bytes = len
                    .checked_mul(4)
                    .ok_or_else(|| self.err("int32 vector length overflow"))?;
                let raw = self.read_exact(bytes)?;
                for chunk in raw.as_chunks::<4>().0 {
                    let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    if v == INT32_EOV {
                        break;
                    }
                    if is_reserved_int32_sentinel(v) {
                        return Err(self.err(format!("reserved BCF INT32 sentinel {v}")));
                    }
                    out.push(v);
                }
                Ok(())
            }
            _ => Err(self.err(format!(
                "expected integer vector (type 1/2/3), found type={ty}"
            ))),
        }
    }
}

fn elem_byte_size(ty: u8) -> Option<usize> {
    match ty {
        TYPE_MISSING => Some(0),
        TYPE_INT8 | TYPE_CHAR => Some(1),
        TYPE_INT16 => Some(2),
        TYPE_INT32 | TYPE_FLOAT32 => Some(4),
        _ => None,
    }
}

#[inline]
fn write_f32_vcf_bytes(
    out: &mut Vec<u8>,
    bits: u32,
    f32_cache: &mut Vec<F32CacheEntry>,
    float_tmp: &mut String,
) {
    if bits == FLOAT_MISSING_BITS {
        out.push(b'.');
        return;
    }
    let v = f32::from_bits(bits);
    if v == 0.0 {
        // Normalize -0.0 and +0.0 to "0"
        out.push(b'0');
        return;
    }
    // Exact integer fast path: every integer in [-2^24, 2^24] is exact in f32
    // and formats identically to i32 under Rust Display (never scientific notation).
    if v.is_finite() && (-16_777_216.0..=16_777_216.0).contains(&v) {
        let iv = v as i32;
        if (iv as f32) == v {
            push_i32_bytes(out, iv);
            return;
        }
    }
    if f32_cache.is_empty() {
        f32_cache.resize(F32_CACHE_SIZE, F32CacheEntry::default());
    }
    let slot = ((bits ^ (bits >> 11) ^ (bits >> 21)) as usize) & (F32_CACHE_SIZE - 1);
    let entry = &mut f32_cache[slot];
    if entry.len > 0 && entry.bits == bits {
        out.extend_from_slice(&entry.bytes[..entry.len as usize]);
        return;
    }
    float_tmp.clear();
    let _ = write!(float_tmp, "{v}");
    let bytes = float_tmp.as_bytes();
    out.extend_from_slice(bytes);
    if bytes.len() <= entry.bytes.len() {
        entry.bits = bits;
        entry.len = bytes.len() as u8;
        entry.bytes[..bytes.len()].copy_from_slice(bytes);
    }
}

/// Decode a single binary [`BcfRecordBuf`] into a plain-text VCF 4.x line (terminated by `\n`).
pub fn decode_record_to_vcf_line(
    header: &BcfHeader,
    rec: &BcfRecordBuf,
    record_index: u64,
    out: &mut String,
) -> Result<(), BcfError> {
    let mut scratch = BcfCodecScratch::new();
    decode_record_to_vcf_line_with_scratch(header, rec, record_index, out, &mut scratch)
}

/// Decode a single binary [`BcfRecordBuf`] into a plain-text VCF 4.x line (terminated by `\n`),
/// reusing `scratch` buffers to eliminate per-record heap allocations.
pub fn decode_record_to_vcf_line_with_scratch(
    header: &BcfHeader,
    rec: &BcfRecordBuf,
    record_index: u64,
    out: &mut String,
    scratch: &mut BcfCodecScratch,
) -> Result<(), BcfError> {
    let mut line_bytes = std::mem::take(&mut scratch.line_bytes);
    line_bytes.clear();
    let res = decode_record_to_vcf_bytes_with_scratch(
        header,
        rec,
        record_index,
        &mut line_bytes,
        scratch,
    );
    if res.is_ok() {
        if let Ok(s) = std::str::from_utf8(&line_bytes) {
            out.push_str(s);
        }
    }
    scratch.line_bytes = line_bytes;
    res
}

/// Decode a single binary [`BcfRecordBuf`] directly into UTF-8 plain-text VCF 4.x bytes
/// (terminated by `\n`), reusing `scratch` buffers to eliminate per-record heap allocations
/// and redundant UTF-8 re-validation on ASCII numeric/genotype fields.
pub fn decode_record_to_vcf_bytes_with_scratch(
    header: &BcfHeader,
    rec: &BcfRecordBuf,
    record_index: u64,
    out: &mut Vec<u8>,
    scratch: &mut BcfCodecScratch,
) -> Result<(), BcfError> {
    if rec.shared.len() < 24 {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "shared BCF record section too short ({} bytes, minimum 24)",
                rec.shared.len()
            ),
        });
    }

    let mut cur = Cursor::new(&rec.shared, record_index);
    let chrom_id = cur.read_i32_le()?;
    let pos0 = cur.read_i32_le()?;
    let _rlen = cur.read_i32_le()?;
    let qual_bits = cur.read_u32_le()?;
    let n_info_allele = cur.read_u32_le()?;
    let n_fmt_sample = cur.read_u32_le()?;

    let n_allele = (n_info_allele >> 16) as usize;
    let n_info = (n_info_allele & 0xFFFF) as usize;
    let n_fmt = (n_fmt_sample >> 24) as usize;
    let n_sample = (n_fmt_sample & 0x00FF_FFFF) as usize;

    if n_sample != header.sample_count() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "record declares {n_sample} samples but BCF header defines {}",
                header.sample_count()
            ),
        });
    }
    if pos0 < 0 {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("negative 0-based BCF position {pos0}"),
        });
    }
    if n_allele == 0 {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "BCF record declares 0 alleles (minimum 1 for REF)".to_string(),
        });
    }

    let chrom = header
        .contig_name(chrom_id)
        .ok_or_else(|| BcfError::InvalidRecord {
            record_index,
            detail: format!("unknown BCF contig IDX {chrom_id}"),
        })?;

    out.reserve(rec.shared.len() + rec.indiv.len() * 3 + 32);

    let BcfCodecScratch {
        filter_ids,
        fmt_meta,
        f32_cache,
        float_tmp,
        ..
    } = scratch;

    // Column 1: CHROM, Column 2: POS (1-based)
    out.extend_from_slice(chrom.as_bytes());
    out.push(b'\t');
    push_i64_bytes(out, (pos0 as i64) + 1);
    out.push(b'\t');

    // Column 3: ID
    let id = cur.read_typed_str()?;
    if id.is_empty() {
        out.push(b'.');
    } else {
        out.extend_from_slice(id.as_bytes());
    }
    out.push(b'\t');

    // Column 4: REF, Column 5: ALT
    let ref_allele = cur.read_typed_str()?;
    if ref_allele.is_empty() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "empty REF allele in BCF record".to_string(),
        });
    }
    out.extend_from_slice(ref_allele.as_bytes());
    out.push(b'\t');

    if n_allele == 1 {
        out.push(b'.');
    } else {
        for i in 1..n_allele {
            if i > 1 {
                out.push(b',');
            }
            let alt = cur.read_typed_str()?;
            if alt.is_empty() {
                out.push(b'.');
            } else {
                out.extend_from_slice(alt.as_bytes());
            }
        }
    }
    out.push(b'\t');

    // Column 6: QUAL
    if qual_bits != FLOAT_MISSING_BITS && !f32::from_bits(qual_bits).is_finite() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "non-finite BCF QUAL float".to_string(),
        });
    }
    write_f32_vcf_bytes(out, qual_bits, f32_cache, float_tmp);
    out.push(b'\t');

    // Column 7: FILTER (fast path for single non-negative INT8 filter IDX, e.g. PASS = 0)
    if cur.pos + 2 <= cur.data.len()
        && cur.data[cur.pos] == ((1 << 4) | TYPE_INT8)
        && (cur.data[cur.pos + 1] as i8) >= 0
    {
        let fid = cur.data[cur.pos + 1] as i8 as i32;
        cur.pos += 2;
        let fname = header
            .string_name(fid)
            .ok_or_else(|| BcfError::InvalidRecord {
                record_index,
                detail: format!("unknown BCF FILTER string IDX {fid}"),
            })?;
        out.extend_from_slice(fname.as_bytes());
    } else {
        cur.read_typed_int_vec(filter_ids)?;
        if filter_ids.is_empty() {
            out.push(b'.');
        } else {
            for (i, &fid) in filter_ids.iter().enumerate() {
                if i > 0 {
                    out.push(b';');
                }
                let fname = header
                    .string_name(fid)
                    .ok_or_else(|| BcfError::InvalidRecord {
                        record_index,
                        detail: format!("unknown BCF FILTER string IDX {fid}"),
                    })?;
                out.extend_from_slice(fname.as_bytes());
            }
        }
    }
    out.push(b'\t');

    // Column 8: INFO
    if n_info == 0 {
        out.push(b'.');
    } else {
        for i in 0..n_info {
            if i > 0 {
                out.push(b';');
            }
            let key_idx = cur.read_int_scalar()?;
            let key_name = header
                .string_name(key_idx)
                .ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: format!("unknown BCF INFO string IDX {key_idx}"),
                })?;
            let is_flag = header.info_is_flag_by_idx(key_idx);
            let (ty, len) = cur.read_typed_header()?;
            let elem_sz = elem_byte_size(ty).ok_or_else(|| {
                cur.err(format!(
                    "unsupported BCF INFO typed value code {ty} for tag `{key_name}`"
                ))
            })?;
            let byte_len = len
                .checked_mul(elem_sz)
                .ok_or_else(|| cur.err("INFO value byte length overflow"))?;
            let raw = cur.read_exact(byte_len)?;

            out.extend_from_slice(key_name.as_bytes());
            if is_flag || (ty == TYPE_MISSING && len == 0) {
                continue;
            }
            out.push(b'=');
            decode_info_value_bytes(ty, len, raw, record_index, out, f32_cache, float_tmp)?;
        }
    }
    if cur.pos != rec.shared.len() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "trailing {} unconsumed bytes in BCF shared section",
                rec.shared.len() - cur.pos
            ),
        });
    }

    // Columns 9+: FORMAT and samples (when n_sample > 0)
    if n_sample > 0 {
        if n_fmt == 0 {
            if !rec.indiv.is_empty() {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: format!(
                        "trailing {} unconsumed bytes in BCF indiv section",
                        rec.indiv.len()
                    ),
                });
            }
            out.extend_from_slice(b"\t.");
            for _ in 0..n_sample {
                out.extend_from_slice(b"\t.");
            }
        } else {
            let mut icur = Cursor::new(&rec.indiv, record_index);
            let gt_idx = header.gt_format_idx();
            fmt_meta.clear();
            fmt_meta.reserve(n_fmt);

            // Scan FORMAT headers and emit Column 9 in a single pass.
            out.push(b'\t');
            for fi in 0..n_fmt {
                let key_idx = icur.read_int_scalar()?;
                let name = header
                    .string_name(key_idx)
                    .ok_or_else(|| BcfError::InvalidRecord {
                        record_index,
                        detail: format!("unknown BCF FORMAT string IDX {key_idx}"),
                    })?;
                let (ty, per_sample_len) = icur.read_typed_header()?;
                let elem_sz = elem_byte_size(ty).ok_or_else(|| {
                    icur.err(format!(
                        "unsupported BCF FORMAT typed value code {ty} for tag `{name}`"
                    ))
                })?;
                let total_bytes = n_sample
                    .checked_mul(per_sample_len)
                    .and_then(|v| v.checked_mul(elem_sz))
                    .ok_or_else(|| icur.err("FORMAT payload size overflow"))?;
                let raw_start = icur.pos;
                let _raw = icur.read_exact(total_bytes)?;
                if fi > 0 {
                    out.push(b':');
                }
                out.extend_from_slice(name.as_bytes());
                let is_gt = match gt_idx {
                    Some(g) => key_idx == g,
                    None => name == "GT",
                };
                fmt_meta.push(FmtSliceMeta {
                    ty,
                    per_sample_len,
                    elem_sz,
                    raw_start,
                    is_gt,
                });
            }
            if icur.pos != rec.indiv.len() {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: format!(
                        "trailing {} unconsumed bytes in BCF indiv section",
                        rec.indiv.len() - icur.pos
                    ),
                });
            }

            // Columns 10..: Per-sample values
            for s in 0..n_sample {
                out.push(b'\t');
                for (fi, f) in fmt_meta.iter().enumerate() {
                    if fi > 0 {
                        out.push(b':');
                    }
                    let stride = f.per_sample_len * f.elem_sz;
                    let start = f.raw_start + s * stride;
                    let slice = &rec.indiv[start..start + stride];
                    if f.is_gt {
                        if f.ty == TYPE_INT8 && f.per_sample_len == 2 {
                            let b0 = slice[0] as i8;
                            let b1 = slice[1] as i8;
                            if (0..=21).contains(&b0) && (0..=21).contains(&b1) {
                                let a0 = (b0 as u8) >> 1;
                                let a1 = (b1 as u8) >> 1;
                                if (a0 == 0 || usize::from(a0 - 1) < n_allele)
                                    && (a1 == 0 || usize::from(a1 - 1) < n_allele)
                                {
                                    let c0 = if a0 == 0 { b'.' } else { b'0' + (a0 - 1) };
                                    let sep = if (b1 & 1) != 0 { b'|' } else { b'/' };
                                    let c1 = if a1 == 0 { b'.' } else { b'0' + (a1 - 1) };
                                    out.extend_from_slice(&[c0, sep, c1]);
                                    continue;
                                }
                            }
                        }
                        decode_gt_sample_bytes(
                            f.ty,
                            f.per_sample_len,
                            slice,
                            n_allele,
                            record_index,
                            out,
                        )?;
                    } else {
                        decode_format_sample_bytes(
                            f.ty,
                            f.per_sample_len,
                            slice,
                            record_index,
                            out,
                            f32_cache,
                            float_tmp,
                        )?;
                    }
                }
            }
        }
    } else if !rec.indiv.is_empty() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "trailing {} unconsumed bytes in BCF indiv section",
                rec.indiv.len()
            ),
        });
    }

    out.push(b'\n');
    Ok(())
}

#[inline]
fn decode_info_value_bytes(
    ty: u8,
    len: usize,
    raw: &[u8],
    record_index: u64,
    out: &mut Vec<u8>,
    f32_cache: &mut Vec<F32CacheEntry>,
    float_tmp: &mut String,
) -> Result<(), BcfError> {
    if len == 0 {
        out.push(b'.');
        return Ok(());
    }
    match ty {
        TYPE_INT8 => {
            if len == 1 {
                let v = raw[0] as i8;
                if v == INT8_EOV || v == INT8_MISSING {
                    out.push(b'.');
                } else if is_reserved_int8_sentinel(v) {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: format!("reserved BCF INT8 sentinel {v}"),
                    });
                } else {
                    push_i32_bytes(out, i32::from(v));
                }
                return Ok(());
            }
            let mut wrote = false;
            for &b in raw {
                let v = b as i8;
                if v == INT8_EOV {
                    break;
                }
                if is_reserved_int8_sentinel(v) {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: format!("reserved BCF INT8 sentinel {v}"),
                    });
                }
                if wrote {
                    out.push(b',');
                }
                if v == INT8_MISSING {
                    out.push(b'.');
                } else {
                    push_i32_bytes(out, i32::from(v));
                }
                wrote = true;
            }
            if !wrote {
                out.push(b'.');
            }
            Ok(())
        }
        TYPE_INT16 => {
            if len == 1 {
                let v = i16::from_le_bytes([raw[0], raw[1]]);
                if v == INT16_EOV || v == INT16_MISSING {
                    out.push(b'.');
                } else if is_reserved_int16_sentinel(v) {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: format!("reserved BCF INT16 sentinel {v}"),
                    });
                } else {
                    push_i32_bytes(out, i32::from(v));
                }
                return Ok(());
            }
            let mut wrote = false;
            for chunk in raw.as_chunks::<2>().0 {
                let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                if v == INT16_EOV {
                    break;
                }
                if is_reserved_int16_sentinel(v) {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: format!("reserved BCF INT16 sentinel {v}"),
                    });
                }
                if wrote {
                    out.push(b',');
                }
                if v == INT16_MISSING {
                    out.push(b'.');
                } else {
                    push_i32_bytes(out, i32::from(v));
                }
                wrote = true;
            }
            if !wrote {
                out.push(b'.');
            }
            Ok(())
        }
        TYPE_INT32 => {
            if len == 1 {
                let v = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                if v == INT32_EOV || v == INT32_MISSING {
                    out.push(b'.');
                } else if is_reserved_int32_sentinel(v) {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: format!("reserved BCF INT32 sentinel {v}"),
                    });
                } else {
                    push_i32_bytes(out, v);
                }
                return Ok(());
            }
            let mut wrote = false;
            for chunk in raw.as_chunks::<4>().0 {
                let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if v == INT32_EOV {
                    break;
                }
                if is_reserved_int32_sentinel(v) {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: format!("reserved BCF INT32 sentinel {v}"),
                    });
                }
                if wrote {
                    out.push(b',');
                }
                if v == INT32_MISSING {
                    out.push(b'.');
                } else {
                    push_i32_bytes(out, v);
                }
                wrote = true;
            }
            if !wrote {
                out.push(b'.');
            }
            Ok(())
        }
        TYPE_FLOAT32 => {
            if len == 1 {
                let bits = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                if bits == FLOAT_EOV_BITS {
                    out.push(b'.');
                } else if bits != FLOAT_MISSING_BITS && !f32::from_bits(bits).is_finite() {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: "non-finite BCF float32 value".to_string(),
                    });
                } else {
                    write_f32_vcf_bytes(out, bits, f32_cache, float_tmp);
                }
                return Ok(());
            }
            let mut wrote = false;
            for chunk in raw.as_chunks::<4>().0 {
                let bits = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if bits == FLOAT_EOV_BITS {
                    break;
                }
                if bits != FLOAT_MISSING_BITS && !f32::from_bits(bits).is_finite() {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: "non-finite BCF float32 value".to_string(),
                    });
                }
                if wrote {
                    out.push(b',');
                }
                write_f32_vcf_bytes(out, bits, f32_cache, float_tmp);
                wrote = true;
            }
            if !wrote {
                out.push(b'.');
            }
            Ok(())
        }
        TYPE_CHAR => {
            let trimmed = match raw.iter().position(|&b| b == 0) {
                Some(z) => &raw[..z],
                None => raw,
            };
            if trimmed.is_empty() || trimmed == [0x07] {
                out.push(b'.');
                return Ok(());
            }
            validate_vcf_token_bytes(trimmed, false, Some(b';'), record_index, "INFO")?;
            let s = std::str::from_utf8(trimmed).map_err(|e| BcfError::InvalidRecord {
                record_index,
                detail: format!("non-UTF-8 INFO string: {e}"),
            })?;
            out.extend_from_slice(s.as_bytes());
            Ok(())
        }
        _ => Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("unsupported INFO value type {ty}"),
        }),
    }
}

fn decode_gt_sample_bytes(
    ty: u8,
    per_sample_len: usize,
    raw: &[u8],
    n_allele: usize,
    record_index: u64,
    out: &mut Vec<u8>,
) -> Result<(), BcfError> {
    if per_sample_len == 0 || ty == TYPE_MISSING {
        out.push(b'.');
        return Ok(());
    }
    let mut wrote = 0usize;
    match ty {
        TYPE_INT8 => {
            for &b in raw {
                let v = b as i8;
                if v == INT8_EOV || v == INT8_MISSING {
                    break;
                }
                write_gt_allele_bytes(v as i32, wrote, n_allele, out, record_index)?;
                wrote += 1;
            }
        }
        TYPE_INT16 => {
            for chunk in raw.as_chunks::<2>().0 {
                let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                if v == INT16_EOV || v == INT16_MISSING {
                    break;
                }
                write_gt_allele_bytes(v as i32, wrote, n_allele, out, record_index)?;
                wrote += 1;
            }
        }
        TYPE_INT32 => {
            for chunk in raw.as_chunks::<4>().0 {
                let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if v == INT32_EOV || v == INT32_MISSING {
                    break;
                }
                write_gt_allele_bytes(v, wrote, n_allele, out, record_index)?;
                wrote += 1;
            }
        }
        _ => {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!("BCF FORMAT/GT must use integer encoding, found type={ty}"),
            });
        }
    }
    if wrote == 0 {
        out.push(b'.');
    }
    Ok(())
}

#[inline]
fn write_gt_allele_bytes(
    v: i32,
    idx_in_gt: usize,
    n_allele: usize,
    out: &mut Vec<u8>,
    record_index: u64,
) -> Result<(), BcfError> {
    if v < 0 {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("invalid negative BCF GT allele encoding {v}"),
        });
    }
    if idx_in_gt > 0 {
        if (v & 1) == 1 {
            out.push(b'|');
        } else {
            out.push(b'/');
        }
    }
    let allele_plus_one = v >> 1;
    if allele_plus_one == 0 {
        out.push(b'.');
    } else {
        let allele = allele_plus_one - 1;
        if (allele as usize) >= n_allele {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!(
                    "BCF GT allele index {allele} out of range for record with {n_allele} alleles"
                ),
            });
        }
        push_i32_bytes(out, allele);
    }
    Ok(())
}

#[inline]
fn decode_format_sample_bytes(
    ty: u8,
    per_sample_len: usize,
    raw: &[u8],
    record_index: u64,
    out: &mut Vec<u8>,
    f32_cache: &mut Vec<F32CacheEntry>,
    float_tmp: &mut String,
) -> Result<(), BcfError> {
    if per_sample_len == 0 || ty == TYPE_MISSING {
        out.push(b'.');
        return Ok(());
    }
    match ty {
        TYPE_INT8 | TYPE_INT16 | TYPE_INT32 | TYPE_FLOAT32 => decode_info_value_bytes(
            ty,
            per_sample_len,
            raw,
            record_index,
            out,
            f32_cache,
            float_tmp,
        ),
        TYPE_CHAR => {
            let trimmed = match raw.iter().position(|&b| b == 0) {
                Some(z) => &raw[..z],
                None => raw,
            };
            if trimmed.is_empty() || trimmed == [0x07] {
                out.push(b'.');
                return Ok(());
            }
            validate_vcf_token_bytes(trimmed, false, Some(b':'), record_index, "FORMAT")?;
            let s = std::str::from_utf8(trimmed).map_err(|e| BcfError::InvalidRecord {
                record_index,
                detail: format!("non-UTF-8 FORMAT string: {e}"),
            })?;
            out.extend_from_slice(s.as_bytes());
            Ok(())
        }
        _ => Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("unsupported FORMAT value type {ty}"),
        }),
    }
}

// ---------------------------------------------------------------------------
// BCFv2.2 Binary Encoder (VCF fields -> BcfRecordBuf)
// ---------------------------------------------------------------------------

fn write_typed_header(buf: &mut Vec<u8>, ty: u8, len: usize) -> Result<(), BcfError> {
    if len < 15 {
        buf.push(((len as u8) << 4) | (ty & 0x0F));
    } else {
        buf.push(0xF0 | (ty & 0x0F));
        let len_i32 = i32::try_from(len).map_err(|_| BcfError::LimitExceeded {
            detail: format!("BCF typed vector length {len} exceeds i32::MAX"),
        })?;
        write_int_scalar(buf, len_i32)?;
    }
    Ok(())
}

fn write_int_scalar(buf: &mut Vec<u8>, v: i32) -> Result<(), BcfError> {
    if (INT8_MIN_VALID..=INT8_MAX_VALID).contains(&v) {
        buf.push((1 << 4) | TYPE_INT8);
        buf.push((v as i8) as u8);
    } else if (INT16_MIN_VALID..=INT16_MAX_VALID).contains(&v) {
        buf.push((1 << 4) | TYPE_INT16);
        buf.extend_from_slice(&(v as i16).to_le_bytes());
    } else if (INT32_MIN_VALID..=INT32_MAX_VALID).contains(&v) {
        buf.push((1 << 4) | TYPE_INT32);
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        return Err(BcfError::LimitExceeded {
            detail: format!("integer {v} falls in BCFv2.2 reserved sentinel range"),
        });
    }
    Ok(())
}

fn write_typed_str(buf: &mut Vec<u8>, s: &str) -> Result<(), BcfError> {
    write_typed_header(buf, TYPE_CHAR, s.len())?;
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

/// Choose the narrowest BCF integer type (`TYPE_INT8`, `TYPE_INT16`, `TYPE_INT32`)
/// that represents every `Some(v)` without colliding with missing/EOV/reserved sentinels.
fn choose_int_width(values: &[Option<i32>], record_index: u64) -> Result<u8, BcfError> {
    let mut width = TYPE_INT8;
    for &opt in values {
        if let Some(v) = opt {
            if (INT8_MIN_VALID..=INT8_MAX_VALID).contains(&v) {
                continue;
            } else if (INT16_MIN_VALID..=INT16_MAX_VALID).contains(&v) {
                if width < TYPE_INT16 {
                    width = TYPE_INT16;
                }
            } else if (INT32_MIN_VALID..=INT32_MAX_VALID).contains(&v) {
                width = TYPE_INT32;
            } else {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: format!(
                        "integer value {v} falls inside BCFv2.2 reserved int32 sentinel range ({INT32_MISSING}..=-2147483641)"
                    ),
                });
            }
        }
    }
    Ok(width)
}

fn write_typed_int_vec(
    buf: &mut Vec<u8>,
    values: &[Option<i32>],
    record_index: u64,
) -> Result<(), BcfError> {
    if values.is_empty() {
        buf.push(TYPE_MISSING);
        return Ok(());
    }
    let width = choose_int_width(values, record_index)?;
    write_typed_header(buf, width, values.len())?;
    match width {
        TYPE_INT8 => {
            for &opt in values {
                let v = opt.map(|x| x as i8).unwrap_or(INT8_MISSING);
                buf.push(v as u8);
            }
        }
        TYPE_INT16 => {
            for &opt in values {
                let v = opt.map(|x| x as i16).unwrap_or(INT16_MISSING);
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        TYPE_INT32 => {
            for &opt in values {
                let v = opt.unwrap_or(INT32_MISSING);
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[inline]
fn parse_ascii_i32(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return None;
    }
    // Non-negative integers up to 9 digits never overflow i32 (max 999_999_999 <= i32::MAX).
    if len <= 9 {
        let mut acc = 0i32;
        for &b in bytes {
            let d = b.wrapping_sub(b'0');
            if d > 9 {
                return s.parse::<i32>().ok();
            }
            acc = acc * 10 + i32::from(d);
        }
        return Some(acc);
    }
    s.parse::<i32>().ok()
}

#[inline]
fn parse_ascii_f32_fast(s: &str) -> Option<f32> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    // Up to 7 unsigned ASCII digits (0..=9_999_999 < 2^24) are exactly representable in IEEE-754 f32.
    if len > 0 && len <= 7 {
        let mut acc = 0u32;
        let mut all_digits = true;
        for &b in bytes {
            let d = b.wrapping_sub(b'0');
            if d > 9 {
                all_digits = false;
                break;
            }
            acc = acc * 10 + u32::from(d);
        }
        if all_digits {
            return Some(acc as f32);
        }
    }
    s.parse::<f32>().ok()
}

#[inline]
fn write_single_int_record(buf: &mut Vec<u8>, v: i32, record_index: u64) -> Result<(), BcfError> {
    if (INT8_MIN_VALID..=INT8_MAX_VALID).contains(&v) {
        buf.push((1 << 4) | TYPE_INT8);
        buf.push((v as i8) as u8);
    } else if (INT16_MIN_VALID..=INT16_MAX_VALID).contains(&v) {
        buf.push((1 << 4) | TYPE_INT16);
        buf.extend_from_slice(&(v as i16).to_le_bytes());
    } else if (INT32_MIN_VALID..=INT32_MAX_VALID).contains(&v) {
        buf.push((1 << 4) | TYPE_INT32);
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "integer value {v} falls inside BCFv2.2 reserved int32 sentinel range ({INT32_MISSING}..=-2147483641)"
            ),
        });
    }
    Ok(())
}

/// Fast-path encoder for 3-byte diploid VCF `GT` values (`0/0`, `0/1`, `1/0`, `1/1`, `./.`,
/// `0|0`, `0|1`, `1|0`, `1|1`, `.|.`, plus any single-digit diploid alleles `0..=9` or `.`).
///
/// Returns `Some((b0, b1))` with exact BCFv2.2 `INT8`-encoded allele bytes, or `None` to fall
/// back to the general parser for multi-digit alleles, haploid/polyploid, or malformed inputs.
#[inline]
fn encode_diploid_gt_fast(bytes: &[u8]) -> Option<(u8, u8)> {
    if bytes.len() != 3 {
        return None;
    }
    let phased = match bytes[1] {
        b'/' => 0u8,
        b'|' => 1u8,
        _ => return None,
    };
    let a0 = match bytes[0] {
        b'.' => 0u8,
        b'0'..=b'9' => (bytes[0] - b'0' + 1) << 1,
        _ => return None,
    };
    let a1 = match bytes[2] {
        b'.' => phased,
        b'0'..=b'9' => ((bytes[2] - b'0' + 1) << 1) | phased,
        _ => return None,
    };
    Some((a0, a1))
}

/// Encode parsed plain-text VCF 4.x record fields into a binary [`BcfRecordBuf`].
#[allow(clippy::too_many_arguments)]
pub fn encode_vcf_fields_to_record(
    header: &BcfHeader,
    record_index: u64,
    chrom: &str,
    pos1: u64,
    id: &str,
    ref_allele: &str,
    alt_raw: &str,
    qual_raw: &str,
    filter_raw: &str,
    info_raw: &str,
    format_raw: Option<&str>,
    samples_raw: &[&str],
    out: &mut BcfRecordBuf,
) -> Result<(), BcfError> {
    let mut scratch = BcfCodecScratch::new();
    encode_vcf_fields_to_record_with_scratch(
        header,
        record_index,
        chrom,
        pos1,
        id,
        ref_allele,
        alt_raw,
        qual_raw,
        filter_raw,
        info_raw,
        format_raw,
        samples_raw,
        out,
        &mut scratch,
    )
}

/// Encode parsed plain-text VCF 4.x record fields into a binary [`BcfRecordBuf`],
/// reusing `scratch` buffers to eliminate per-record heap allocations.
#[allow(clippy::too_many_arguments)]
pub fn encode_vcf_fields_to_record_with_scratch(
    header: &BcfHeader,
    record_index: u64,
    chrom: &str,
    pos1: u64,
    id: &str,
    ref_allele: &str,
    alt_raw: &str,
    qual_raw: &str,
    filter_raw: &str,
    info_raw: &str,
    format_raw: Option<&str>,
    samples_raw: &[&str],
    out: &mut BcfRecordBuf,
    scratch: &mut BcfCodecScratch,
) -> Result<(), BcfError> {
    out.clear();

    let chrom_id = match scratch.last_chrom_id {
        Some(cached) if header.contig_name(cached) == Some(chrom) => cached,
        _ => {
            let id = header
                .contig_idx(chrom)
                .ok_or_else(|| BcfError::UndeclaredContig {
                    record_index,
                    chrom: chrom.to_string(),
                })?;
            scratch.last_chrom_id = Some(id);
            id
        }
    };
    if pos1 == 0 {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "VCF POS must be >= 1".to_string(),
        });
    }
    let pos0 = i32::try_from(pos1 - 1).map_err(|_| BcfError::InvalidRecord {
        record_index,
        detail: format!("VCF POS {pos1} exceeds BCFv2.2 i32 0-based position range"),
    })?;
    if ref_allele.is_empty() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "empty REF allele".to_string(),
        });
    }

    // Parse QUAL
    let qual_bits = if qual_raw == "." {
        FLOAT_MISSING_BITS
    } else {
        let q: f32 = parse_ascii_f32_fast(qual_raw).ok_or_else(|| BcfError::InvalidRecord {
            record_index,
            detail: "invalid QUAL float".to_string(),
        })?;
        if !q.is_finite() {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: "non-finite QUAL float".to_string(),
            });
        }
        q.to_bits()
    };

    // Alleles: REF + ALTs (when ALT == ".", n_allele == 1)
    scratch.alt_ranges.clear();
    if alt_raw != "." {
        let bytes = alt_raw.as_bytes();
        if bytes.len() == 1 && bytes[0] != b',' {
            scratch.alt_ranges.push((0, 1));
        } else {
            let mut start = 0usize;
            for (i, &b) in bytes.iter().enumerate() {
                if b == b',' {
                    if i == start {
                        return Err(BcfError::InvalidRecord {
                            record_index,
                            detail: "empty allele in ALT column".to_string(),
                        });
                    }
                    scratch.alt_ranges.push((start, i));
                    start = i + 1;
                }
            }
            if start >= bytes.len() {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: "empty allele in ALT column".to_string(),
                });
            }
            scratch.alt_ranges.push((start, bytes.len()));
        }
    }
    let n_allele = 1usize + scratch.alt_ranges.len();
    if n_allele > u16::MAX as usize {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("record has {n_allele} alleles (exceeds BCFv2.2 u16 limit 65535)"),
        });
    }

    // Parse INFO entries and detect INFO/END for rlen
    scratch.info_ranges.clear();
    let mut info_end: Option<i64> = None;
    if info_raw != "." {
        let bytes = info_raw.as_bytes();
        let mut start = 0usize;
        while start <= bytes.len() {
            let mut end = start;
            while end < bytes.len() && bytes[end] != b';' {
                end += 1;
            }
            if end > start {
                let mut eq = None;
                for (p, &b) in bytes[start..end].iter().enumerate() {
                    if b == b'=' {
                        eq = Some(start + p);
                        break;
                    }
                }
                let (k_range, v_range) = match eq {
                    Some(eq_pos) => ((start, eq_pos), Some((eq_pos + 1, end))),
                    None => ((start, end), None),
                };
                if k_range.1 - k_range.0 == 3 && &info_raw[k_range.0..k_range.1] == "END" {
                    if let Some((vs, ve)) = v_range {
                        if let Ok(end_pos) = info_raw[vs..ve].parse::<i64>() {
                            info_end = Some(end_pos);
                        }
                    }
                }
                scratch.info_ranges.push((k_range, v_range));
            }
            if end == bytes.len() {
                break;
            }
            start = end + 1;
        }
    }
    if scratch.info_ranges.len() > u16::MAX as usize {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "record has {} INFO fields (exceeds BCFv2.2 u16 limit 65535)",
                scratch.info_ranges.len()
            ),
        });
    }

    // Compute rlen (END - POS + 1 if valid INFO/END >= POS, else REF.len())
    let rlen_i64 = match info_end {
        Some(end_pos) if end_pos >= pos1 as i64 => end_pos - (pos1 as i64) + 1,
        _ => ref_allele.len() as i64,
    };
    let rlen = i32::try_from(rlen_i64).map_err(|_| BcfError::InvalidRecord {
        record_index,
        detail: format!("record reference length {rlen_i64} exceeds BCFv2.2 i32 range"),
    })?;

    // Validate sample counts and encode FORMAT/indiv section first so we know n_fmt
    let n_sample = header.sample_count();
    if n_sample > 0 {
        if samples_raw.len() != n_sample {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!(
                    "expected {n_sample} sample columns per header, found {}",
                    samples_raw.len()
                ),
            });
        }
    } else if !samples_raw.is_empty() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "header defines 0 samples, but record contains {} sample columns",
                samples_raw.len()
            ),
        });
    }

    let n_fmt = if n_sample == 0 {
        0usize
    } else {
        match format_raw {
            None | Some(".") => 0usize,
            Some(fmt_str) => encode_indiv_section(
                header,
                record_index,
                fmt_str,
                samples_raw,
                &mut out.indiv,
                scratch,
            )?,
        }
    };
    if n_fmt > u8::MAX as usize {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("record has {n_fmt} FORMAT fields (exceeds BCFv2.2 u8 limit 255)"),
        });
    }
    if n_sample > 0x00FF_FFFF {
        return Err(BcfError::LimitExceeded {
            detail: format!("sample count {n_sample} exceeds BCFv2.2 24-bit limit"),
        });
    }

    // Write 24-byte shared fixed header
    let n_info_allele = ((n_allele as u32) << 16) | (scratch.info_ranges.len() as u32);
    let n_fmt_sample = ((n_fmt as u32) << 24) | (n_sample as u32);

    let mut fixed = [0u8; 24];
    fixed[0..4].copy_from_slice(&chrom_id.to_le_bytes());
    fixed[4..8].copy_from_slice(&pos0.to_le_bytes());
    fixed[8..12].copy_from_slice(&rlen.to_le_bytes());
    fixed[12..16].copy_from_slice(&qual_bits.to_le_bytes());
    fixed[16..20].copy_from_slice(&n_info_allele.to_le_bytes());
    fixed[20..24].copy_from_slice(&n_fmt_sample.to_le_bytes());
    out.shared.extend_from_slice(&fixed);

    // ID
    if id == "." {
        write_typed_str(&mut out.shared, "")?;
    } else {
        write_typed_str(&mut out.shared, id)?;
    }

    // Alleles: REF then ALTs
    write_typed_str(&mut out.shared, ref_allele)?;
    for &(s, e) in &scratch.alt_ranges {
        write_typed_str(&mut out.shared, &alt_raw[s..e])?;
    }

    // FILTER
    if filter_raw == "." {
        out.shared.push(TYPE_MISSING);
    } else if filter_raw == "PASS" {
        // Fast path: "PASS" is always declared at string IDX 0 (1-element INT8 vector).
        out.shared.push((1 << 4) | TYPE_INT8);
        out.shared.push(0);
    } else {
        scratch.fids.clear();
        for tok in filter_raw.split(';') {
            if !header.is_declared_filter(tok) {
                return Err(BcfError::UndeclaredTag {
                    record_index,
                    kind: "FILTER",
                    tag: tok.to_string(),
                });
            }
            let idx = header
                .string_idx(tok)
                .ok_or_else(|| BcfError::UndeclaredTag {
                    record_index,
                    kind: "FILTER",
                    tag: tok.to_string(),
                })?;
            scratch.fids.push(Some(idx));
        }
        write_typed_int_vec(&mut out.shared, &scratch.fids, record_index)?;
    }

    // INFO entries
    for &(k_range, v_range) in &scratch.info_ranges {
        let key = &info_raw[k_range.0..k_range.1];
        let opt_val = v_range.map(|(vs, ve)| &info_raw[vs..ve]);
        let def = match scratch.last_info_idx {
            Some(cached) => match header.info_def_by_idx(cached) {
                Some(d) if d.id == key => d,
                _ => {
                    let d = header
                        .info_def(key)
                        .ok_or_else(|| BcfError::UndeclaredTag {
                            record_index,
                            kind: "INFO",
                            tag: key.to_string(),
                        })?;
                    scratch.last_info_idx = Some(d.idx);
                    d
                }
            },
            None => {
                let d = header
                    .info_def(key)
                    .ok_or_else(|| BcfError::UndeclaredTag {
                        record_index,
                        kind: "INFO",
                        tag: key.to_string(),
                    })?;
                scratch.last_info_idx = Some(d.idx);
                d
            }
        };
        write_int_scalar(&mut out.shared, def.idx)?;
        match def.tag_type {
            TagType::Flag => {
                if let Some(v) = opt_val {
                    if v != "1" && v != "true" {
                        return Err(BcfError::InvalidRecord {
                            record_index,
                            detail: "INFO Flag field cannot carry an explicit value".to_string(),
                        });
                    }
                }
                out.shared.push(TYPE_MISSING);
            }
            TagType::Integer => {
                let raw_val = opt_val.ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: "INFO Integer field missing `=<value>`".to_string(),
                })?;
                if let Some(parsed) = parse_ascii_i32(raw_val) {
                    write_single_int_record(&mut out.shared, parsed, record_index)?;
                } else {
                    scratch.ints.clear();
                    for tok in raw_val.split(',') {
                        if tok == "." {
                            scratch.ints.push(None);
                        } else {
                            let parsed =
                                parse_ascii_i32(tok).ok_or_else(|| BcfError::InvalidRecord {
                                    record_index,
                                    detail: "invalid INFO Integer element".to_string(),
                                })?;
                            scratch.ints.push(Some(parsed));
                        }
                    }
                    write_typed_int_vec(&mut out.shared, &scratch.ints, record_index)?;
                }
            }
            TagType::Float => {
                let raw_val = opt_val.ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: "INFO Float field missing `=<value>`".to_string(),
                })?;
                scratch.floats.clear();
                for tok in raw_val.split(',') {
                    if tok == "." {
                        scratch.floats.push(FLOAT_MISSING_BITS);
                    } else {
                        let v: f32 =
                            parse_ascii_f32_fast(tok).ok_or_else(|| BcfError::InvalidRecord {
                                record_index,
                                detail: "invalid INFO Float element".to_string(),
                            })?;
                        if !v.is_finite() {
                            return Err(BcfError::InvalidRecord {
                                record_index,
                                detail: "non-finite INFO Float element".to_string(),
                            });
                        }
                        scratch.floats.push(v.to_bits());
                    }
                }
                write_typed_header(&mut out.shared, TYPE_FLOAT32, scratch.floats.len())?;
                for &bits in &scratch.floats {
                    out.shared.extend_from_slice(&bits.to_le_bytes());
                }
            }
            TagType::Character | TagType::String => {
                let raw_val = opt_val.ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: "INFO String/Character field missing `=<value>`".to_string(),
                })?;
                write_typed_str(&mut out.shared, raw_val)?;
            }
        }
    }

    Ok(())
}

fn encode_indiv_section(
    header: &BcfHeader,
    record_index: u64,
    fmt_str: &str,
    samples_raw: &[&str],
    indiv: &mut Vec<u8>,
    scratch: &mut BcfCodecScratch,
) -> Result<usize, BcfError> {
    let n_sample = samples_raw.len();

    // Fast path for single-field `FORMAT=GT` with all-diploid genotypes (e.g. `0/0`, `0/1`, `1/1`, `./.`, `0|1`).
    // Any non-matching sample (extra `:`, haploid/polyploid, multi-digit allele, malformed GT)
    // rolls back `indiv` and falls through to the general encoder for exact byte/error parity.
    if fmt_str == "GT" {
        if let Some(gt_idx) = header.gt_format_idx() {
            let indiv_start = indiv.len();
            write_int_scalar(indiv, gt_idx)?;
            indiv.push((2 << 4) | TYPE_INT8);
            indiv.reserve(n_sample.saturating_mul(2));
            let mut all_fast = true;
            for &sample_str in samples_raw {
                if let Some((a, b)) = encode_diploid_gt_fast(sample_str.as_bytes()) {
                    indiv.push(a);
                    indiv.push(b);
                } else {
                    all_fast = false;
                    break;
                }
            }
            if all_fast {
                return Ok(1);
            }
            indiv.truncate(indiv_start);
        }
    }

    scratch.fmt_key_ranges.clear();
    {
        let bytes = fmt_str.as_bytes();
        let mut start = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            if b == b':' {
                if i == start {
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: "malformed FORMAT column".to_string(),
                    });
                }
                scratch.fmt_key_ranges.push((start, i));
                start = i + 1;
            }
        }
        if start >= bytes.len() {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: "malformed FORMAT column".to_string(),
            });
        }
        scratch.fmt_key_ranges.push((start, bytes.len()));
    }
    let n_fmt = scratch.fmt_key_ranges.len();

    scratch.sample_fields.clear();
    scratch.sample_fields.resize(n_sample * n_fmt, (0, 0));
    scratch.sample_field_counts.clear();
    scratch.sample_field_counts.reserve(n_sample);

    for (si, &s) in samples_raw.iter().enumerate() {
        let base = si * n_fmt;
        let bytes = s.as_bytes();
        let mut start = 0usize;
        let mut count = 0usize;
        let mut p = 0usize;
        loop {
            if p == bytes.len() || bytes[p] == b':' {
                count += 1;
                if count > n_fmt {
                    // Count remaining colons for exact error message parity.
                    let mut total = count;
                    for &b in &bytes[p.saturating_add(1).min(bytes.len())..] {
                        if b == b':' {
                            total += 1;
                        }
                    }
                    return Err(BcfError::InvalidRecord {
                        record_index,
                        detail: format!(
                            "sample #{si} has {total} colon-separated fields but FORMAT declares {n_fmt}"
                        ),
                    });
                }
                scratch.sample_fields[base + count - 1] = (start, p);
                if p == bytes.len() {
                    break;
                }
                start = p + 1;
            }
            p += 1;
        }
        scratch.sample_field_counts.push(count);
    }

    for fi in 0..n_fmt {
        let (ks, ke) = scratch.fmt_key_ranges[fi];
        let key = &fmt_str[ks..ke];

        if key == "GT" {
            let gt_idx = header
                .gt_format_idx()
                .ok_or_else(|| BcfError::UndeclaredTag {
                    record_index,
                    kind: "FORMAT",
                    tag: "GT".to_string(),
                })?;
            write_int_scalar(indiv, gt_idx)?;

            // Single-pass diploid INT8 fast path for GT inside multi-field FORMAT.
            let gt_start = indiv.len();
            indiv.push((2 << 4) | TYPE_INT8);
            indiv.reserve(n_sample.saturating_mul(2));
            let mut all_fast = true;
            for (si, &sample_str) in samples_raw.iter().enumerate() {
                if fi < scratch.sample_field_counts[si] {
                    let (a, b) = scratch.sample_fields[si * n_fmt + fi];
                    if let Some((b0, b1)) = encode_diploid_gt_fast(&sample_str.as_bytes()[a..b]) {
                        indiv.push(b0);
                        indiv.push(b1);
                        continue;
                    }
                }
                all_fast = false;
                break;
            }
            if all_fast {
                continue;
            }
            indiv.truncate(gt_start);

            scratch.flat_gt.clear();
            scratch.sample_ranges.clear();
            let mut max_ploidy = 1usize;
            for (si, &sample_str) in samples_raw.iter().enumerate() {
                let raw = if fi < scratch.sample_field_counts[si] {
                    let (a, b) = scratch.sample_fields[si * n_fmt + fi];
                    &sample_str[a..b]
                } else {
                    "."
                };
                let off = scratch.flat_gt.len();
                scratch.gt_tmp.clear();
                parse_gt_string_into(raw, record_index, &mut scratch.gt_tmp)?;
                let len = scratch.gt_tmp.len();
                if len > max_ploidy {
                    max_ploidy = len;
                }
                scratch.flat_gt.extend_from_slice(&scratch.gt_tmp);
                scratch.sample_ranges.push((off, len));
            }
            let width = choose_gt_int_width(&scratch.flat_gt, record_index)?;
            write_typed_header(indiv, width, max_ploidy)?;
            for &(off, len) in &scratch.sample_ranges {
                let sample_gt = &scratch.flat_gt[off..off + len];
                match width {
                    TYPE_INT8 => {
                        for &v in sample_gt {
                            indiv.push((v as i8) as u8);
                        }
                        for _ in len..max_ploidy {
                            indiv.push(INT8_EOV as u8);
                        }
                    }
                    TYPE_INT16 => {
                        for &v in sample_gt {
                            indiv.extend_from_slice(&(v as i16).to_le_bytes());
                        }
                        for _ in len..max_ploidy {
                            indiv.extend_from_slice(&INT16_EOV.to_le_bytes());
                        }
                    }
                    TYPE_INT32 => {
                        for &v in sample_gt {
                            indiv.extend_from_slice(&v.to_le_bytes());
                        }
                        for _ in len..max_ploidy {
                            indiv.extend_from_slice(&INT32_EOV.to_le_bytes());
                        }
                    }
                    _ => unreachable!(),
                }
            }
            continue;
        }

        let def = match scratch.last_fmt_idx {
            Some(cached) => match header.format_def_by_idx(cached) {
                Some(d) if d.id == key => d,
                _ => {
                    let d = header
                        .format_def(key)
                        .ok_or_else(|| BcfError::UndeclaredTag {
                            record_index,
                            kind: "FORMAT",
                            tag: key.to_string(),
                        })?;
                    scratch.last_fmt_idx = Some(d.idx);
                    d
                }
            },
            None => {
                let d = header
                    .format_def(key)
                    .ok_or_else(|| BcfError::UndeclaredTag {
                        record_index,
                        kind: "FORMAT",
                        tag: key.to_string(),
                    })?;
                scratch.last_fmt_idx = Some(d.idx);
                d
            }
        };
        write_int_scalar(indiv, def.idx)?;

        match def.tag_type {
            TagType::Integer => {
                scratch.flat_int.clear();
                scratch.sample_ranges.clear();
                let mut max_len = 1usize;
                for (si, &sample_str) in samples_raw.iter().enumerate() {
                    let raw = if fi < scratch.sample_field_counts[si] {
                        let (a, b) = scratch.sample_fields[si * n_fmt + fi];
                        &sample_str[a..b]
                    } else {
                        "."
                    };
                    let off = scratch.flat_int.len();
                    if let Some(parsed) = parse_ascii_i32(raw) {
                        scratch.flat_int.push(Some(parsed));
                    } else {
                        for tok in raw.split(',') {
                            if tok == "." {
                                scratch.flat_int.push(None);
                            } else {
                                let parsed = parse_ascii_i32(tok).ok_or_else(|| {
                                    BcfError::InvalidRecord {
                                        record_index,
                                        detail: format!(
                                            "invalid FORMAT Integer element in field #{fi}"
                                        ),
                                    }
                                })?;
                                scratch.flat_int.push(Some(parsed));
                            }
                        }
                    }
                    let len = scratch.flat_int.len() - off;
                    if len > max_len {
                        max_len = len;
                    }
                    scratch.sample_ranges.push((off, len));
                }
                let width = choose_int_width(&scratch.flat_int, record_index)?;
                write_typed_header(indiv, width, max_len)?;
                for &(off, len) in &scratch.sample_ranges {
                    let vals = &scratch.flat_int[off..off + len];
                    match width {
                        TYPE_INT8 => {
                            for &opt in vals {
                                indiv.push(opt.map(|x| x as i8).unwrap_or(INT8_MISSING) as u8);
                            }
                            for _ in len..max_len {
                                indiv.push(INT8_EOV as u8);
                            }
                        }
                        TYPE_INT16 => {
                            for &opt in vals {
                                let v = opt.map(|x| x as i16).unwrap_or(INT16_MISSING);
                                indiv.extend_from_slice(&v.to_le_bytes());
                            }
                            for _ in len..max_len {
                                indiv.extend_from_slice(&INT16_EOV.to_le_bytes());
                            }
                        }
                        TYPE_INT32 => {
                            for &opt in vals {
                                let v = opt.unwrap_or(INT32_MISSING);
                                indiv.extend_from_slice(&v.to_le_bytes());
                            }
                            for _ in len..max_len {
                                indiv.extend_from_slice(&INT32_EOV.to_le_bytes());
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
            TagType::Float => {
                scratch.flat_float.clear();
                scratch.sample_ranges.clear();
                let mut max_len = 1usize;
                for (si, &sample_str) in samples_raw.iter().enumerate() {
                    let raw = if fi < scratch.sample_field_counts[si] {
                        let (a, b) = scratch.sample_fields[si * n_fmt + fi];
                        &sample_str[a..b]
                    } else {
                        "."
                    };
                    let off = scratch.flat_float.len();
                    for tok in raw.split(',') {
                        if tok == "." {
                            scratch.flat_float.push(FLOAT_MISSING_BITS);
                        } else {
                            let v: f32 = parse_ascii_f32_fast(tok).ok_or_else(|| {
                                BcfError::InvalidRecord {
                                    record_index,
                                    detail: format!("invalid FORMAT Float element in field #{fi}"),
                                }
                            })?;
                            if !v.is_finite() {
                                return Err(BcfError::InvalidRecord {
                                    record_index,
                                    detail: format!(
                                        "non-finite FORMAT Float element in field #{fi}"
                                    ),
                                });
                            }
                            scratch.flat_float.push(v.to_bits());
                        }
                    }
                    let len = scratch.flat_float.len() - off;
                    if len > max_len {
                        max_len = len;
                    }
                    scratch.sample_ranges.push((off, len));
                }
                write_typed_header(indiv, TYPE_FLOAT32, max_len)?;
                for &(off, len) in &scratch.sample_ranges {
                    let vals = &scratch.flat_float[off..off + len];
                    for &bits in vals {
                        indiv.extend_from_slice(&bits.to_le_bytes());
                    }
                    for _ in len..max_len {
                        indiv.extend_from_slice(&FLOAT_EOV_BITS.to_le_bytes());
                    }
                }
            }
            TagType::String | TagType::Character => {
                // Match bcftools / htslib fixed-width NUL-padded FORMAT string layout:
                // stride = max_byte_len + 1 so every sample string is NUL-terminated.
                let mut max_len = 0usize;
                scratch.str_slices.clear();
                for si in 0..samples_raw.len() {
                    let (a, b) = if fi < scratch.sample_field_counts[si] {
                        scratch.sample_fields[si * n_fmt + fi]
                    } else {
                        (0, 0)
                    };
                    let len = if fi < scratch.sample_field_counts[si] {
                        b - a
                    } else {
                        1
                    };
                    if len > max_len {
                        max_len = len;
                    }
                    scratch.str_slices.push((a, b));
                }
                let stride = max_len + 1;
                write_typed_header(indiv, TYPE_CHAR, stride)?;
                for (si, &sample_str) in samples_raw.iter().enumerate() {
                    let bytes = if fi < scratch.sample_field_counts[si] {
                        let (a, b) = scratch.str_slices[si];
                        &sample_str.as_bytes()[a..b]
                    } else {
                        b"."
                    };
                    indiv.extend_from_slice(bytes);
                    for _ in bytes.len()..stride {
                        indiv.push(0);
                    }
                }
            }
            TagType::Flag => {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: format!("FORMAT field #{fi} cannot have Type=Flag per VCF 4.x"),
                });
            }
        }
    }

    Ok(n_fmt)
}

fn choose_gt_int_width(values: &[i32], record_index: u64) -> Result<u8, BcfError> {
    let mut width = TYPE_INT8;
    for &v in values {
        if (INT8_MIN_VALID..=INT8_MAX_VALID).contains(&v) {
            continue;
        } else if (INT16_MIN_VALID..=INT16_MAX_VALID).contains(&v) {
            if width < TYPE_INT16 {
                width = TYPE_INT16;
            }
        } else if (INT32_MIN_VALID..=INT32_MAX_VALID).contains(&v) {
            width = TYPE_INT32;
        } else {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!(
                    "integer value {v} falls inside BCFv2.2 reserved int32 sentinel range ({INT32_MISSING}..=-2147483641)"
                ),
            });
        }
    }
    Ok(width)
}

/// Parse a VCF `GT` string (`0/1`, `0|1`, `./.`, `.`, `1`, `0|.`, `0/1/2`) into BCF GT ints.
fn parse_gt_string_into(raw: &str, record_index: u64, out: &mut Vec<i32>) -> Result<(), BcfError> {
    if raw.is_empty() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "empty FORMAT/GT value".to_string(),
        });
    }
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut phased = false;

    loop {
        let start = i;
        while i < bytes.len() && bytes[i] != b'/' && bytes[i] != b'|' {
            i += 1;
        }
        let tok = &raw[start..i];
        if tok.is_empty() {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: "malformed FORMAT/GT value".to_string(),
            });
        }
        let encoded = if tok == "." {
            if phased {
                1i32
            } else {
                0i32
            }
        } else {
            let allele: i32 = tok.parse().map_err(|_| BcfError::InvalidRecord {
                record_index,
                detail: "invalid allele index in FORMAT/GT".to_string(),
            })?;
            if !(0..=(i32::MAX / 2) - 2).contains(&allele) {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: "out-of-range allele index in FORMAT/GT".to_string(),
                });
            }
            ((allele + 1) << 1) | i32::from(phased)
        };
        out.push(encoded);

        if i >= bytes.len() {
            break;
        }
        phased = bytes[i] == b'|';
        i += 1;
    }

    Ok(())
}
