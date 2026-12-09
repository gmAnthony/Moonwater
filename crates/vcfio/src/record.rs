/// A validated VCF 4.x data record parsed by [`crate::VcfReader`].
///
/// Reusing one `VcfRecord` across [`crate::VcfReader::read_record`] calls
/// avoids per-record heap allocations while streaming (`O(L_max)` space).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VcfRecord {
    /// Non-empty printable ASCII (`0x21..=0x7E`) chromosome / contig name (column 1).
    pub chrom: String,
    /// 1-based positive genomic coordinate (`>= 1`, column 2).
    pub pos: u64,
    /// Reference allele (column 4), non-empty printable ASCII without whitespace.
    pub ref_allele: String,
    /// Raw ALT field (column 5), non-empty printable ASCII without whitespace
    /// (`.` for no alternate allele, or comma-separated non-empty alleles).
    pub alt_raw: String,
    /// Raw QUAL field (column 6), non-empty printable ASCII without whitespace
    /// (`.` when missing, or a quality score token).
    pub qual: String,
    /// FILTER field (column 7), non-empty printable ASCII without whitespace.
    pub filter: String,
}

impl VcfRecord {
    /// Returns `true` iff `FILTER` is exactly `"PASS"` (case-sensitive).
    pub fn is_pass(&self) -> bool {
        self.filter == "PASS"
    }

    /// Iterate over comma-separated ALT allele slices in `alt_raw`.
    pub fn alt_alleles(&self) -> std::str::Split<'_, char> {
        self.alt_raw.split(',')
    }
}

/// Returns `true` iff `bytes` is a non-empty printable non-whitespace ASCII token (`0x21..=0x7E`).
pub(crate) fn is_valid_ascii_token(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&b| (0x21..=0x7E).contains(&b))
}

/// Returns `true` iff `bytes` is a valid non-empty ALT token with no empty comma-separated entries.
pub(crate) fn is_valid_alt_raw(bytes: &[u8]) -> bool {
    is_valid_ascii_token(bytes) && bytes.split(|&b| b == b',').all(|seg| !seg.is_empty())
}
