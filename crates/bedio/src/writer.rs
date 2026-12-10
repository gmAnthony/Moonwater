use std::io::Write;

use crate::error::{Error, ErrorKind};
use crate::record::{is_valid_chrom, BedRecord};

/// Write one canonical plain-text BED3 line (`chrom\tstart\tend\n`).
///
/// Validates `chrom` (non-empty printable ASCII `0x21..=0x7E`) and strict
/// half-open bounds (`start < end`), returning [`ErrorKind::InvalidWrite`]
/// rather than silently emitting malformed BED3.
pub fn write_bed3<W: Write>(
    writer: &mut W,
    chrom: &str,
    start: u64,
    end: u64,
) -> Result<(), Error> {
    if !is_valid_chrom(chrom.as_bytes()) || start >= end {
        return Err(Error::new(ErrorKind::InvalidWrite, None, None));
    }
    writeln!(writer, "{chrom}\t{start}\t{end}").map_err(|e| Error::io(e, None, None))
}

/// Write a [`BedRecord`] as one canonical plain-text BED3 line.
pub fn write_record<W: Write>(writer: &mut W, record: &BedRecord) -> Result<(), Error> {
    write_bed3(writer, &record.chrom, record.start, record.end)
}

/// Write one plain-text BED3+ line (`chrom\tstart\tend[\textra]\n`).
///
/// Validates `chrom` (non-empty printable ASCII `0x21..=0x7E`) and strict
/// half-open bounds (`start < end`), returning [`ErrorKind::InvalidWrite`]
/// rather than silently emitting malformed BED.
pub fn write_bed_with_extra<W: Write>(
    writer: &mut W,
    chrom: &str,
    start: u64,
    end: u64,
    extra_fields: Option<&[u8]>,
) -> Result<(), Error> {
    if !is_valid_chrom(chrom.as_bytes()) || start >= end {
        return Err(Error::new(ErrorKind::InvalidWrite, None, None));
    }
    write!(writer, "{chrom}\t{start}\t{end}").map_err(|e| Error::io(e, None, None))?;
    if let Some(extra) = extra_fields {
        writer
            .write_all(b"\t")
            .map_err(|e| Error::io(e, None, None))?;
        writer
            .write_all(extra)
            .map_err(|e| Error::io(e, None, None))?;
    }
    writer
        .write_all(b"\n")
        .map_err(|e| Error::io(e, None, None))
}
