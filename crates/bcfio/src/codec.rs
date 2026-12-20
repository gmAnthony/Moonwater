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
            TYPE_INT8 => Ok(self.read_u8()? as i8 as i32),
            TYPE_INT16 => {
                let b = self.read_exact(2)?;
                Ok(i16::from_le_bytes([b[0], b[1]]) as i32)
            }
            TYPE_INT32 => self.read_i32_le(),
            _ => Err(self.err(format!(
                "expected integer typed scalar (1/2/3), found type={ty}"
            ))),
        }
    }

    /// Read a typed `char` slice (ID, REF, ALT).
    fn read_typed_str(&mut self) -> Result<&'a str, BcfError> {
        let (ty, len) = self.read_typed_header()?;
        if ty == TYPE_MISSING && len == 0 {
            return Ok("");
        }
        if ty != TYPE_CHAR {
            return Err(self.err(format!("expected BCF char string (type=7), got type={ty}")));
        }
        let raw = self.read_exact(len)?;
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

fn write_f32_vcf(out: &mut String, bits: u32) {
    if bits == FLOAT_MISSING_BITS {
        out.push('.');
        return;
    }
    let v = f32::from_bits(bits);
    if v == 0.0 {
        // Normalize -0.0 and +0.0 to "0"
        out.push('0');
    } else {
        let _ = write!(out, "{v}");
    }
}

/// Decode a single binary [`BcfRecordBuf`] into a plain-text VCF 4.x line (terminated by `\n`).
pub fn decode_record_to_vcf_line(
    header: &BcfHeader,
    rec: &BcfRecordBuf,
    record_index: u64,
    out: &mut String,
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

    // Column 1: CHROM, Column 2: POS (1-based)
    out.push_str(chrom);
    out.push('\t');
    let _ = write!(out, "{}", (pos0 as i64) + 1);
    out.push('\t');

    // Column 3: ID
    let id = cur.read_typed_str()?;
    if id.is_empty() {
        out.push('.');
    } else {
        out.push_str(id);
    }
    out.push('\t');

    // Column 4: REF, Column 5: ALT
    let ref_allele = cur.read_typed_str()?;
    if ref_allele.is_empty() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "empty REF allele in BCF record".to_string(),
        });
    }
    out.push_str(ref_allele);
    out.push('\t');

    if n_allele == 1 {
        out.push('.');
    } else {
        for i in 1..n_allele {
            if i > 1 {
                out.push(',');
            }
            let alt = cur.read_typed_str()?;
            if alt.is_empty() {
                out.push('.');
            } else {
                out.push_str(alt);
            }
        }
    }
    out.push('\t');

    // Column 6: QUAL
    write_f32_vcf(out, qual_bits);
    out.push('\t');

    // Column 7: FILTER
    let mut filter_ids = Vec::new();
    cur.read_typed_int_vec(&mut filter_ids)?;
    if filter_ids.is_empty() {
        out.push('.');
    } else {
        for (i, &fid) in filter_ids.iter().enumerate() {
            if i > 0 {
                out.push(';');
            }
            let fname = header
                .string_name(fid)
                .ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: format!("unknown BCF FILTER string IDX {fid}"),
                })?;
            out.push_str(fname);
        }
    }
    out.push('\t');

    // Column 8: INFO
    if n_info == 0 {
        out.push('.');
    } else {
        for i in 0..n_info {
            if i > 0 {
                out.push(';');
            }
            let key_idx = cur.read_int_scalar()?;
            let key_name = header
                .string_name(key_idx)
                .ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: format!("unknown BCF INFO string IDX {key_idx}"),
                })?;
            let is_flag = header
                .info_def(key_name)
                .is_some_and(|d| d.tag_type == TagType::Flag);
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

            out.push_str(key_name);
            if is_flag || (ty == TYPE_MISSING && len == 0) {
                continue;
            }
            out.push('=');
            decode_info_value(ty, len, raw, record_index, out)?;
        }
    }

    // Columns 9+: FORMAT and samples (when n_sample > 0)
    if n_sample > 0 {
        if n_fmt == 0 {
            out.push_str("\t.");
            for _ in 0..n_sample {
                out.push_str("\t.");
            }
        } else {
            let mut icur = Cursor::new(&rec.indiv, record_index);
            struct FmtSlice<'a> {
                name: &'a str,
                ty: u8,
                per_sample_len: usize,
                elem_sz: usize,
                raw: &'a [u8],
                is_gt: bool,
            }
            let mut fields: Vec<FmtSlice<'_>> = Vec::with_capacity(n_fmt);
            for _ in 0..n_fmt {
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
                let raw = icur.read_exact(total_bytes)?;
                fields.push(FmtSlice {
                    name,
                    ty,
                    per_sample_len,
                    elem_sz,
                    raw,
                    is_gt: name == "GT",
                });
            }

            // Column 9: FORMAT keys
            out.push('\t');
            for (i, f) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(':');
                }
                out.push_str(f.name);
            }

            // Columns 10..: Per-sample values
            for s in 0..n_sample {
                out.push('\t');
                for (fi, f) in fields.iter().enumerate() {
                    if fi > 0 {
                        out.push(':');
                    }
                    let stride = f.per_sample_len * f.elem_sz;
                    let slice = &f.raw[s * stride..(s + 1) * stride];
                    if f.is_gt {
                        decode_gt_sample(f.ty, f.per_sample_len, slice, record_index, out)?;
                    } else {
                        decode_format_sample(f.ty, f.per_sample_len, slice, record_index, out)?;
                    }
                }
            }
        }
    }

    out.push('\n');
    Ok(())
}

fn decode_info_value(
    ty: u8,
    len: usize,
    raw: &[u8],
    record_index: u64,
    out: &mut String,
) -> Result<(), BcfError> {
    if len == 0 {
        out.push('.');
        return Ok(());
    }
    match ty {
        TYPE_CHAR => {
            let trimmed = match raw.iter().position(|&b| b == 0) {
                Some(z) => &raw[..z],
                None => raw,
            };
            let s = std::str::from_utf8(trimmed).map_err(|e| BcfError::InvalidRecord {
                record_index,
                detail: format!("non-UTF-8 INFO string: {e}"),
            })?;
            if s.is_empty() {
                out.push('.');
            } else {
                out.push_str(s);
            }
            Ok(())
        }
        TYPE_INT8 => {
            let mut wrote = false;
            for &b in raw {
                let v = b as i8;
                if v == INT8_EOV {
                    break;
                }
                if wrote {
                    out.push(',');
                }
                if v == INT8_MISSING {
                    out.push('.');
                } else {
                    let _ = write!(out, "{v}");
                }
                wrote = true;
            }
            if !wrote {
                out.push('.');
            }
            Ok(())
        }
        TYPE_INT16 => {
            let mut wrote = false;
            for chunk in raw.as_chunks::<2>().0 {
                let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                if v == INT16_EOV {
                    break;
                }
                if wrote {
                    out.push(',');
                }
                if v == INT16_MISSING {
                    out.push('.');
                } else {
                    let _ = write!(out, "{v}");
                }
                wrote = true;
            }
            if !wrote {
                out.push('.');
            }
            Ok(())
        }
        TYPE_INT32 => {
            let mut wrote = false;
            for chunk in raw.as_chunks::<4>().0 {
                let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if v == INT32_EOV {
                    break;
                }
                if wrote {
                    out.push(',');
                }
                if v == INT32_MISSING {
                    out.push('.');
                } else {
                    let _ = write!(out, "{v}");
                }
                wrote = true;
            }
            if !wrote {
                out.push('.');
            }
            Ok(())
        }
        TYPE_FLOAT32 => {
            let mut wrote = false;
            for chunk in raw.as_chunks::<4>().0 {
                let bits = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if bits == FLOAT_EOV_BITS {
                    break;
                }
                if wrote {
                    out.push(',');
                }
                write_f32_vcf(out, bits);
                wrote = true;
            }
            if !wrote {
                out.push('.');
            }
            Ok(())
        }
        _ => Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("unsupported INFO value type {ty}"),
        }),
    }
}

fn decode_gt_sample(
    ty: u8,
    per_sample_len: usize,
    raw: &[u8],
    record_index: u64,
    out: &mut String,
) -> Result<(), BcfError> {
    if per_sample_len == 0 || ty == TYPE_MISSING {
        out.push('.');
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
                write_gt_allele(v as i32, wrote, out, record_index)?;
                wrote += 1;
            }
        }
        TYPE_INT16 => {
            for chunk in raw.as_chunks::<2>().0 {
                let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                if v == INT16_EOV || v == INT16_MISSING {
                    break;
                }
                write_gt_allele(v as i32, wrote, out, record_index)?;
                wrote += 1;
            }
        }
        TYPE_INT32 => {
            for chunk in raw.as_chunks::<4>().0 {
                let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if v == INT32_EOV || v == INT32_MISSING {
                    break;
                }
                write_gt_allele(v, wrote, out, record_index)?;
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
        out.push('.');
    }
    Ok(())
}

fn write_gt_allele(
    v: i32,
    idx_in_gt: usize,
    out: &mut String,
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
            out.push('|');
        } else {
            out.push('/');
        }
    }
    let allele_plus_one = v >> 1;
    if allele_plus_one == 0 {
        out.push('.');
    } else {
        let _ = write!(out, "{}", allele_plus_one - 1);
    }
    Ok(())
}

fn decode_format_sample(
    ty: u8,
    per_sample_len: usize,
    raw: &[u8],
    record_index: u64,
    out: &mut String,
) -> Result<(), BcfError> {
    if per_sample_len == 0 || ty == TYPE_MISSING {
        out.push('.');
        return Ok(());
    }
    match ty {
        TYPE_CHAR => {
            let trimmed = match raw.iter().position(|&b| b == 0) {
                Some(z) => &raw[..z],
                None => raw,
            };
            if trimmed.is_empty() || trimmed == [0x07] {
                out.push('.');
                return Ok(());
            }
            let s = std::str::from_utf8(trimmed).map_err(|e| BcfError::InvalidRecord {
                record_index,
                detail: format!("non-UTF-8 FORMAT string: {e}"),
            })?;
            out.push_str(s);
            Ok(())
        }
        TYPE_INT8 | TYPE_INT16 | TYPE_INT32 | TYPE_FLOAT32 => {
            decode_info_value(ty, per_sample_len, raw, record_index, out)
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
    out.clear();

    let chrom_id = header
        .contig_idx(chrom)
        .ok_or_else(|| BcfError::UndeclaredContig {
            record_index,
            chrom: chrom.to_string(),
        })?;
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
        let q: f32 = qual_raw.parse().map_err(|_| BcfError::InvalidRecord {
            record_index,
            detail: format!("invalid QUAL float `{qual_raw}`"),
        })?;
        if !q.is_finite() {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!("non-finite QUAL value `{qual_raw}`"),
            });
        }
        q.to_bits()
    };

    // Alleles: REF + ALTs (when ALT == ".", n_allele == 1)
    let mut alts: Vec<&str> = Vec::new();
    if alt_raw != "." {
        for tok in alt_raw.split(',') {
            if tok.is_empty() {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: format!("empty allele in ALT `{alt_raw}`"),
                });
            }
            alts.push(tok);
        }
    }
    let n_allele = 1usize + alts.len();
    if n_allele > u16::MAX as usize {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("record has {n_allele} alleles (exceeds BCFv2.2 u16 limit 65535)"),
        });
    }

    // Parse INFO entries and detect INFO/END for rlen
    let mut info_entries: Vec<(&str, Option<&str>)> = Vec::new();
    let mut info_end: Option<i64> = None;
    if info_raw != "." {
        for item in info_raw.split(';') {
            if item.is_empty() {
                continue;
            }
            let (k, v) = match item.split_once('=') {
                Some((k, v)) => (k, Some(v)),
                None => (item, None),
            };
            if k == "END" {
                if let Some(val_str) = v {
                    if let Ok(end_pos) = val_str.parse::<i64>() {
                        info_end = Some(end_pos);
                    }
                }
            }
            info_entries.push((k, v));
        }
    }
    if info_entries.len() > u16::MAX as usize {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "record has {} INFO fields (exceeds BCFv2.2 u16 limit 65535)",
                info_entries.len()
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
            Some(fmt_str) => {
                encode_indiv_section(header, record_index, fmt_str, samples_raw, &mut out.indiv)?
            }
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
    let n_info_allele = ((n_allele as u32) << 16) | (info_entries.len() as u32);
    let n_fmt_sample = ((n_fmt as u32) << 24) | (n_sample as u32);

    out.shared.extend_from_slice(&chrom_id.to_le_bytes());
    out.shared.extend_from_slice(&pos0.to_le_bytes());
    out.shared.extend_from_slice(&rlen.to_le_bytes());
    out.shared.extend_from_slice(&qual_bits.to_le_bytes());
    out.shared.extend_from_slice(&n_info_allele.to_le_bytes());
    out.shared.extend_from_slice(&n_fmt_sample.to_le_bytes());

    // ID
    if id == "." {
        write_typed_str(&mut out.shared, "")?;
    } else {
        write_typed_str(&mut out.shared, id)?;
    }

    // Alleles: REF then ALTs
    write_typed_str(&mut out.shared, ref_allele)?;
    for alt in &alts {
        write_typed_str(&mut out.shared, alt)?;
    }

    // FILTER
    if filter_raw == "." {
        out.shared.push(TYPE_MISSING);
    } else {
        let mut fids: Vec<Option<i32>> = Vec::new();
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
            fids.push(Some(idx));
        }
        write_typed_int_vec(&mut out.shared, &fids, record_index)?;
    }

    // INFO entries
    for &(key, opt_val) in &info_entries {
        let def = header
            .info_def(key)
            .ok_or_else(|| BcfError::UndeclaredTag {
                record_index,
                kind: "INFO",
                tag: key.to_string(),
            })?;
        write_int_scalar(&mut out.shared, def.idx)?;
        match def.tag_type {
            TagType::Flag => {
                if let Some(v) = opt_val {
                    if v != "1" && v != "true" {
                        return Err(BcfError::InvalidRecord {
                            record_index,
                            detail: format!("INFO Flag `{key}` cannot carry value `{v}`"),
                        });
                    }
                }
                out.shared.push(TYPE_MISSING);
            }
            TagType::Integer => {
                let raw_val = opt_val.ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: format!("INFO Integer `{key}` missing `=<value>`"),
                })?;
                let mut ints = Vec::new();
                for tok in raw_val.split(',') {
                    if tok == "." {
                        ints.push(None);
                    } else {
                        let parsed: i32 = tok.parse().map_err(|_| BcfError::InvalidRecord {
                            record_index,
                            detail: format!("invalid INFO Integer `{key}` element `{tok}`"),
                        })?;
                        ints.push(Some(parsed));
                    }
                }
                write_typed_int_vec(&mut out.shared, &ints, record_index)?;
            }
            TagType::Float => {
                let raw_val = opt_val.ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: format!("INFO Float `{key}` missing `=<value>`"),
                })?;
                let toks: Vec<&str> = raw_val.split(',').collect();
                write_typed_header(&mut out.shared, TYPE_FLOAT32, toks.len())?;
                for tok in toks {
                    if tok == "." {
                        out.shared
                            .extend_from_slice(&FLOAT_MISSING_BITS.to_le_bytes());
                    } else {
                        let v: f32 = tok.parse().map_err(|_| BcfError::InvalidRecord {
                            record_index,
                            detail: format!("invalid INFO Float `{key}` element `{tok}`"),
                        })?;
                        if !v.is_finite() {
                            return Err(BcfError::InvalidRecord {
                                record_index,
                                detail: format!("non-finite INFO Float `{key}` element `{tok}`"),
                            });
                        }
                        out.shared.extend_from_slice(&v.to_bits().to_le_bytes());
                    }
                }
            }
            TagType::Character | TagType::String => {
                let raw_val = opt_val.ok_or_else(|| BcfError::InvalidRecord {
                    record_index,
                    detail: format!("INFO String/Character `{key}` missing `=<value>`"),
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
) -> Result<usize, BcfError> {
    let fmt_keys: Vec<&str> = fmt_str.split(':').collect();
    if fmt_keys.is_empty() || fmt_keys.iter().any(|k| k.is_empty()) {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: format!("malformed FORMAT column `{fmt_str}`"),
        });
    }

    let n_sample = samples_raw.len();
    let sample_parts: Vec<Vec<&str>> = samples_raw.iter().map(|s| s.split(':').collect()).collect();
    for (si, parts) in sample_parts.iter().enumerate() {
        if parts.len() > fmt_keys.len() {
            return Err(BcfError::InvalidRecord {
                record_index,
                detail: format!(
                    "sample #{si} has {} colon-separated fields but FORMAT declares {}",
                    parts.len(),
                    fmt_keys.len()
                ),
            });
        }
    }

    for (fi, &key) in fmt_keys.iter().enumerate() {
        let def = header
            .format_def(key)
            .ok_or_else(|| BcfError::UndeclaredTag {
                record_index,
                kind: "FORMAT",
                tag: key.to_string(),
            })?;
        write_int_scalar(indiv, def.idx)?;

        if key == "GT" {
            let mut per_sample: Vec<Vec<i32>> = Vec::with_capacity(n_sample);
            let mut max_ploidy = 1usize;
            let mut all_vals: Vec<Option<i32>> = Vec::new();
            for parts in &sample_parts {
                let raw = parts.get(fi).copied().unwrap_or(".");
                let encoded = parse_gt_string(raw, record_index)?;
                if encoded.len() > max_ploidy {
                    max_ploidy = encoded.len();
                }
                for &v in &encoded {
                    all_vals.push(Some(v));
                }
                per_sample.push(encoded);
            }
            let width = choose_int_width(&all_vals, record_index)?;
            write_typed_header(indiv, width, max_ploidy)?;
            for sample_gt in &per_sample {
                match width {
                    TYPE_INT8 => {
                        for &v in sample_gt {
                            indiv.push((v as i8) as u8);
                        }
                        for _ in sample_gt.len()..max_ploidy {
                            indiv.push(INT8_EOV as u8);
                        }
                    }
                    TYPE_INT16 => {
                        for &v in sample_gt {
                            indiv.extend_from_slice(&(v as i16).to_le_bytes());
                        }
                        for _ in sample_gt.len()..max_ploidy {
                            indiv.extend_from_slice(&INT16_EOV.to_le_bytes());
                        }
                    }
                    TYPE_INT32 => {
                        for &v in sample_gt {
                            indiv.extend_from_slice(&v.to_le_bytes());
                        }
                        for _ in sample_gt.len()..max_ploidy {
                            indiv.extend_from_slice(&INT32_EOV.to_le_bytes());
                        }
                    }
                    _ => unreachable!(),
                }
            }
            continue;
        }

        match def.tag_type {
            TagType::Integer => {
                let mut per_sample: Vec<Vec<Option<i32>>> = Vec::with_capacity(n_sample);
                let mut max_len = 1usize;
                let mut all_vals: Vec<Option<i32>> = Vec::new();
                for parts in &sample_parts {
                    let raw = parts.get(fi).copied().unwrap_or(".");
                    let mut vals = Vec::new();
                    for tok in raw.split(',') {
                        if tok == "." {
                            vals.push(None);
                        } else {
                            let parsed: i32 = tok.parse().map_err(|_| BcfError::InvalidRecord {
                                record_index,
                                detail: format!("invalid FORMAT Integer `{key}` element `{tok}`"),
                            })?;
                            vals.push(Some(parsed));
                            all_vals.push(Some(parsed));
                        }
                    }
                    if vals.len() > max_len {
                        max_len = vals.len();
                    }
                    per_sample.push(vals);
                }
                let width = choose_int_width(&all_vals, record_index)?;
                write_typed_header(indiv, width, max_len)?;
                for vals in &per_sample {
                    match width {
                        TYPE_INT8 => {
                            for &opt in vals {
                                indiv.push(opt.map(|x| x as i8).unwrap_or(INT8_MISSING) as u8);
                            }
                            for _ in vals.len()..max_len {
                                indiv.push(INT8_EOV as u8);
                            }
                        }
                        TYPE_INT16 => {
                            for &opt in vals {
                                let v = opt.map(|x| x as i16).unwrap_or(INT16_MISSING);
                                indiv.extend_from_slice(&v.to_le_bytes());
                            }
                            for _ in vals.len()..max_len {
                                indiv.extend_from_slice(&INT16_EOV.to_le_bytes());
                            }
                        }
                        TYPE_INT32 => {
                            for &opt in vals {
                                let v = opt.unwrap_or(INT32_MISSING);
                                indiv.extend_from_slice(&v.to_le_bytes());
                            }
                            for _ in vals.len()..max_len {
                                indiv.extend_from_slice(&INT32_EOV.to_le_bytes());
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
            TagType::Float => {
                let mut per_sample: Vec<Vec<u32>> = Vec::with_capacity(n_sample);
                let mut max_len = 1usize;
                for parts in &sample_parts {
                    let raw = parts.get(fi).copied().unwrap_or(".");
                    let mut vals = Vec::new();
                    for tok in raw.split(',') {
                        if tok == "." {
                            vals.push(FLOAT_MISSING_BITS);
                        } else {
                            let v: f32 = tok.parse().map_err(|_| BcfError::InvalidRecord {
                                record_index,
                                detail: format!("invalid FORMAT Float `{key}` element `{tok}`"),
                            })?;
                            if !v.is_finite() {
                                return Err(BcfError::InvalidRecord {
                                    record_index,
                                    detail: format!(
                                        "non-finite FORMAT Float `{key}` element `{tok}`"
                                    ),
                                });
                            }
                            vals.push(v.to_bits());
                        }
                    }
                    if vals.len() > max_len {
                        max_len = vals.len();
                    }
                    per_sample.push(vals);
                }
                write_typed_header(indiv, TYPE_FLOAT32, max_len)?;
                for vals in &per_sample {
                    for &bits in vals {
                        indiv.extend_from_slice(&bits.to_le_bytes());
                    }
                    for _ in vals.len()..max_len {
                        indiv.extend_from_slice(&FLOAT_EOV_BITS.to_le_bytes());
                    }
                }
            }
            TagType::String | TagType::Character => {
                // Match bcftools / htslib fixed-width NUL-padded FORMAT string layout:
                // stride = max_byte_len + 1 so every sample string is NUL-terminated.
                let mut max_len = 0usize;
                let mut slices: Vec<&[u8]> = Vec::with_capacity(n_sample);
                for parts in &sample_parts {
                    let raw = parts.get(fi).copied().unwrap_or(".");
                    let bytes = raw.as_bytes();
                    if bytes.len() > max_len {
                        max_len = bytes.len();
                    }
                    slices.push(bytes);
                }
                let stride = max_len + 1;
                write_typed_header(indiv, TYPE_CHAR, stride)?;
                for bytes in slices {
                    indiv.extend_from_slice(bytes);
                    for _ in bytes.len()..stride {
                        indiv.push(0);
                    }
                }
            }
            TagType::Flag => {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: format!("FORMAT field `{key}` cannot have Type=Flag per VCF 4.x"),
                });
            }
        }
    }

    Ok(fmt_keys.len())
}

/// Parse a VCF `GT` string (`0/1`, `0|1`, `./.`, `.`, `1`, `0|.`, `0/1/2`) into BCF GT ints.
fn parse_gt_string(raw: &str, record_index: u64) -> Result<Vec<i32>, BcfError> {
    if raw.is_empty() {
        return Err(BcfError::InvalidRecord {
            record_index,
            detail: "empty FORMAT/GT value".to_string(),
        });
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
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
                detail: format!("malformed FORMAT/GT `{raw}`"),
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
                detail: format!("invalid allele `{tok}` in FORMAT/GT `{raw}`"),
            })?;
            if !(0..=(i32::MAX / 2) - 2).contains(&allele) {
                return Err(BcfError::InvalidRecord {
                    record_index,
                    detail: format!("out-of-range allele `{tok}` in FORMAT/GT `{raw}`"),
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

    Ok(out)
}
