/// Validated VCF 4.x header metadata parsed by [`crate::VcfReader`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcfHeader {
    /// Declared file format token after `##fileformat=` (for example `"VCFv4.2"`).
    pub file_format: String,
    /// Number of `##...` meta-information lines (including `##fileformat=`).
    pub meta_line_count: u64,
    /// Total number of tab-separated columns declared by the `#CHROM` header line (`>= 8`).
    pub column_count: usize,
    /// Number of sample columns declared after `FORMAT` (`0` for 8-column sites-only
    /// or 9-column `FORMAT`-only headers).
    pub sample_count: usize,
    /// Sample column names in header order (empty when `sample_count == 0`).
    pub samples: Vec<String>,
    /// Verbatim validated header lines (`##...` meta-information lines followed by
    /// the `#CHROM\t...` column header), each stripped of trailing `\r`/`\n`.
    pub header_lines: Vec<Vec<u8>>,
}
