use crate::attributes::{get_gff3_attribute, get_gtf_attribute};
use crate::Format;

/// Validated GFF/GTF strand (column 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Strand {
    /// Positive / forward strand (`+`).
    Plus,
    /// Negative / reverse strand (`-`).
    Minus,
    /// Unstranded / not relevant (`.`).
    #[default]
    Unstranded,
    /// Relevant strand is unknown (`?`).
    Unknown,
}

impl Strand {
    /// Parse a single-byte GFF/GTF strand token.
    pub const fn from_byte(b: u8) -> Option<Self> {
        match b {
            b'+' => Some(Strand::Plus),
            b'-' => Some(Strand::Minus),
            b'.' => Some(Strand::Unstranded),
            b'?' => Some(Strand::Unknown),
            _ => None,
        }
    }

    /// Canonical single-character GFF/GTF representation (`"+"`, `"-"`, `"."`, or `"?"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Strand::Plus => "+",
            Strand::Minus => "-",
            Strand::Unstranded => ".",
            Strand::Unknown => "?",
        }
    }

    /// Strict BED6 strand projection (`"+"`, `"-"`, or `"."`, mapping `?` to `.`).
    pub const fn as_bed6_str(self) -> &'static str {
        match self {
            Strand::Plus => "+",
            Strand::Minus => "-",
            Strand::Unstranded | Strand::Unknown => ".",
        }
    }
}

/// Validated GFF/GTF CDS reading-frame phase (column 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Phase {
    /// Phase `0`.
    Zero,
    /// Phase `1`.
    One,
    /// Phase `2`.
    Two,
    /// Missing / not applicable (`.`).
    #[default]
    None,
}

impl Phase {
    /// Parse a single-byte GFF/GTF phase token.
    pub const fn from_byte(b: u8) -> Option<Self> {
        match b {
            b'0' => Some(Phase::Zero),
            b'1' => Some(Phase::One),
            b'2' => Some(Phase::Two),
            b'.' => Some(Phase::None),
            _ => None,
        }
    }

    /// Canonical single-character GFF/GTF representation (`"0"`, `"1"`, `"2"`, or `"."`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Phase::Zero => "0",
            Phase::One => "1",
            Phase::Two => "2",
            Phase::None => ".",
        }
    }
}

/// A validated 9-column plain-text GFF3 or GTF annotation record.
///
/// Reused across calls to [`crate::GffReader::read_record`] to avoid per-record
/// heap allocations in streaming microtools.
///
/// Invariant for every record yielded by [`crate::GffReader`]:
/// `1 <= start <= end` (strict 1-based closed interval `[start, end]`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GffRecord {
    /// Format under which this record was parsed (controls [`GffRecord::attribute`]).
    pub format: Format,
    /// Column 1: sequence / contig identifier (printable ASCII without whitespace).
    pub seqid: String,
    /// Column 2: annotation source (non-empty printable ASCII).
    pub source: String,
    /// Column 3: feature type (non-empty printable ASCII, e.g. `gene`, `exon`, `CDS`).
    pub feature_type: String,
    /// Column 4: 1-based inclusive start coordinate (`>= 1`).
    pub start: u64,
    /// Column 5: 1-based inclusive end coordinate (`>= start`).
    pub end: u64,
    /// Column 6: raw validated score string (`.` or finite ASCII decimal/scientific float).
    pub score: String,
    /// Column 7: validated strand (`+`, `-`, `.`, `?`).
    pub strand: Strand,
    /// Column 8: validated phase (`0`, `1`, `2`, `.`).
    pub phase: Phase,
    /// Column 9: raw validated UTF-8 attributes string.
    pub attributes: String,
}

impl GffRecord {
    /// Clear all fields while retaining allocated string capacities.
    pub fn clear(&mut self) {
        self.seqid.clear();
        self.source.clear();
        self.feature_type.clear();
        self.start = 0;
        self.end = 0;
        self.score.clear();
        self.strand = Strand::Unstranded;
        self.phase = Phase::None;
        self.attributes.clear();
    }

    /// Exact inclusive feature length in bases (`end - start + 1`).
    ///
    /// Returns `0` only on an unpopulated default record (`start == 0 || start > end`).
    pub const fn len(&self) -> u64 {
        if self.start == 0 || self.start > self.end {
            0
        } else {
            (self.end - self.start) + 1
        }
    }

    /// Returns `true` when this record is unpopulated (`len() == 0`).
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Exact 0-based half-open BED start coordinate (`start - 1`).
    pub const fn bed_start(&self) -> u64 {
        self.start.saturating_sub(1)
    }

    /// Exact 0-based half-open BED end coordinate (`end`).
    pub const fn bed_end(&self) -> u64 {
        self.end
    }

    /// Deterministic attribute lookup according to `self.format` (`Format::Gff3` or `Format::Gtf`).
    pub fn attribute(&self, key: &str) -> Option<String> {
        match self.format {
            Format::Gff3 => get_gff3_attribute(&self.attributes, key),
            Format::Gtf => get_gtf_attribute(&self.attributes, key),
        }
    }
}

/// Returns `true` when `bytes` is a valid `seqid`: non-empty printable ASCII
/// without whitespace (`0x21..=0x7E`).
pub(crate) fn is_valid_seqid(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&b| (0x21..=0x7E).contains(&b))
}

/// Returns `true` when `bytes` is a valid `source` or `feature_type`:
/// non-empty printable ASCII without tabs or control characters (`0x20..=0x7E`).
pub(crate) fn is_valid_printable_ascii(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&b| (0x20..=0x7E).contains(&b))
}

/// Returns `true` when `bytes` is `.` or a strict finite ASCII decimal/scientific float.
///
/// Rejects empty tokens, whitespace, NaN, Inf, Infinity, and overflowed exponents.
pub(crate) fn is_valid_score(bytes: &[u8]) -> bool {
    if bytes == b"." {
        return true;
    }
    if bytes.is_empty() || !bytes.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
        return false;
    }
    let mut i = 0usize;
    if matches!(bytes[i], b'+' | b'-') {
        i += 1;
        if i == bytes.len() {
            return false;
        }
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;

    let mut frac_digits = 0usize;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - frac_start;
    }

    if int_digits == 0 && frac_digits == 0 {
        return false;
    }

    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }

    if i != bytes.len() {
        return false;
    }

    match std::str::from_utf8(bytes) {
        Ok(s) => s.parse::<f64>().is_ok_and(f64::is_finite),
        Err(_) => false,
    }
}

/// Returns `true` when `bytes` is valid UTF-8 with no ASCII control characters
/// (`0x00..=0x1F` or `0x7F`).
pub(crate) fn is_valid_attributes(bytes: &[u8]) -> bool {
    if bytes.iter().any(|&b| b < 0x20 || b == 0x7F) {
        return false;
    }
    std::str::from_utf8(bytes).is_ok()
}
