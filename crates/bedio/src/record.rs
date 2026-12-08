/// A validated 0-based half-open `[start, end)` BED3 genomic interval.
///
/// Reusing one `BedRecord` across [`crate::BedReader::read_record`] calls
/// avoids per-record `String` allocations while streaming.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct BedRecord {
    /// Non-empty printable ASCII (`0x21..=0x7E`) chromosome / sequence name.
    pub chrom: String,
    /// 0-based inclusive start coordinate.
    pub start: u64,
    /// 0-based exclusive end coordinate (`start < end` for all valid records).
    pub end: u64,
}

impl BedRecord {
    /// Create a `BedRecord` directly (primarily useful in tests and writers).
    pub fn new(chrom: impl Into<String>, start: u64, end: u64) -> Self {
        Self {
            chrom: chrom.into(),
            start,
            end,
        }
    }

    /// Exact interval length `end - start` in bases (saturating to `0` if invalid).
    pub const fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` when `start >= end` (never true for records emitted by `BedReader`).
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

/// Returns `true` iff `bytes` is a valid BED chromosome name (non-empty printable
/// non-whitespace ASCII `0x21..=0x7E`).
pub(crate) fn is_valid_chrom(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&b| (0x21..=0x7E).contains(&b))
}
