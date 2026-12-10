//! Plain-text `.chrom.sizes` / `.fa.fai` genome coordinate table parser and
//! canonical contig normalizer for Moonwater interval microtools.
//!
//! - Accepts UCSC `.chrom.sizes` (2 tab-separated columns: `<chrom>\t<size>`)
//!   and SAMtools `.fa.fai` (5 tab-separated columns where column 1 is `<chrom>`
//!   and column 2 is `<size>`).
//! - Rejects compressed container signatures (gzip, bzip2, xz, zstd) at byte 0.
//! - Rejects empty genomes (0 contigs), duplicate chromosome names, non-positive
//!   or non-numeric sizes, invalid chromosome names, and execution limit violations.
//! - Preserves exact genome file insertion order alongside `O(1)` lookup.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead};

use crate::reader::{fill, looks_compressed, parse_u64_strict, strip_trailing_cr};
use crate::record::is_valid_chrom;
use crate::Limits;

const MAGIC_LEN: usize = 6;

/// What went wrong while reading a plain-text `.chrom.sizes` / `.fa.fai` genome file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GenomeErrorKind {
    /// Underlying reader I/O error. [`GenomeError::io_error`] holds the cause.
    Io,
    /// Input starts with a gzip, bzip2, xz, or zstd signature. Plain text only;
    /// decompress before reading.
    CompressedInput,
    /// Genome file contains 0 chromosome entries (empty or comments/blanks only).
    EmptyGenome,
    /// Data line has fewer than 2 tab-separated fields (`<chrom>\t<size>`).
    TooFewFields { found: usize },
    /// Chromosome name (column 1) is empty or contains whitespace or non-printable ASCII.
    InvalidChrom,
    /// Chromosome size (column 2) is not a positive unsigned ASCII `u64` integer (`>= 1`).
    InvalidSize,
    /// Chromosome name appeared more than once in the genome file.
    DuplicateChrom,
    /// Input line exceeded [`crate::Limits::max_line_bytes`]. Rejected, never truncated.
    LineTooLong { limit: usize },
    /// Chromosome entry count exceeded [`crate::Limits::max_records`]. Rejected, never truncated.
    TooManyRecords { limit: usize },
}

/// Structured error returned when parsing a `.chrom.sizes` / `.fa.fai` genome file.
#[derive(Debug)]
pub struct GenomeError {
    kind: GenomeErrorKind,
    line: Option<u64>,
    record: Option<u64>,
    io: Option<io::Error>,
}

impl GenomeError {
    fn new(kind: GenomeErrorKind, line: Option<u64>, record: Option<u64>) -> Self {
        Self {
            kind,
            line,
            record,
            io: None,
        }
    }

    fn io(err: io::Error, line: Option<u64>, record: Option<u64>) -> Self {
        Self {
            kind: GenomeErrorKind::Io,
            line,
            record,
            io: Some(err),
        }
    }

    /// The rejection rule that fired.
    pub fn kind(&self) -> GenomeErrorKind {
        self.kind
    }

    /// 1-based input line number, when applicable.
    pub fn line(&self) -> Option<u64> {
        self.line
    }

    /// 0-based contig record index, when applicable.
    pub fn record_index(&self) -> Option<u64> {
        self.record
    }

    /// Underlying `std::io::Error` for [`GenomeErrorKind::Io`].
    pub fn io_error(&self) -> Option<&io::Error> {
        self.io.as_ref()
    }

    /// Returns `true` when the failure was caused by an execution limit rather than malformed input.
    pub fn is_limit(&self) -> bool {
        matches!(
            self.kind,
            GenomeErrorKind::LineTooLong { .. } | GenomeErrorKind::TooManyRecords { .. }
        )
    }
}

impl fmt::Display for GenomeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            GenomeErrorKind::Io => match &self.io {
                Some(e) => write!(f, "I/O error: {e}")?,
                None => f.write_str("I/O error")?,
            },
            GenomeErrorKind::CompressedInput => f.write_str(
                "genome input is compressed (gzip, bzip2, xz, or zstd signature); decompress it first",
            )?,
            GenomeErrorKind::EmptyGenome => {
                f.write_str("genome file must contain at least one chromosome size entry")?
            }
            GenomeErrorKind::TooFewFields { found } => write!(
                f,
                "genome line must have at least 2 tab-separated fields (<chrom>\\t<size>), found {found}"
            )?,
            GenomeErrorKind::InvalidChrom => f.write_str(
                "chromosome name must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            GenomeErrorKind::InvalidSize => f.write_str(
                "chromosome size must be a positive unsigned ASCII u64 integer (>= 1)",
            )?,
            GenomeErrorKind::DuplicateChrom => {
                f.write_str("duplicate chromosome name in genome file")?
            }
            GenomeErrorKind::LineTooLong { limit } => {
                write!(f, "genome line exceeds the {limit}-byte limit")?
            }
            GenomeErrorKind::TooManyRecords { limit } => {
                write!(f, "genome contig count exceeds the {limit}-record limit")?
            }
        }
        if let Some(line) = self.line {
            write!(f, " (line {line})")?;
        }
        if let Some(record) = self.record {
            write!(f, " (record {record})")?;
        }
        Ok(())
    }
}

impl std::error::Error for GenomeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.io
            .as_ref()
            .map(|e| e as &(dyn std::error::Error + 'static))
    }
}

/// Validated chromosome-size table parsed from a `.chrom.sizes` or `.fa.fai` file.
///
/// Preserves exact file insertion order (`entries`) while offering `O(1)`
/// chromosome lookup (`get`, `get_with_index`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Genome {
    entries: Vec<(String, u64)>,
    by_name: HashMap<String, usize>,
}

impl Genome {
    /// Parse a plain-text `.chrom.sizes` or `.fa.fai` stream with explicit [`Limits`].
    pub fn from_reader<R: BufRead>(mut reader: R, limits: Limits) -> Result<Self, GenomeError> {
        let mut prefix = [0u8; MAGIC_LEN];
        let mut prefix_len = 0usize;
        let mut prefix_pos = 0usize;

        while prefix_len < MAGIC_LEN {
            let buf = fill(&mut reader).map_err(|e| GenomeError::io(e, Some(1), None))?;
            if buf.is_empty() {
                break;
            }
            let take = buf.len().min(MAGIC_LEN - prefix_len);
            prefix[prefix_len..prefix_len + take].copy_from_slice(&buf[..take]);
            reader.consume(take);
            prefix_len += take;
        }
        if looks_compressed(&prefix[..prefix_len]) {
            return Err(GenomeError::new(
                GenomeErrorKind::CompressedInput,
                Some(1),
                None,
            ));
        }

        let mut entries: Vec<(String, u64)> = Vec::new();
        let mut by_name: HashMap<String, usize> = HashMap::new();
        let mut line_buf: Vec<u8> = Vec::new();
        let mut line_number: u64 = 0;
        let mut records_read: u64 = 0;

        loop {
            line_buf.clear();
            let read_any = match read_bounded_line(
                &mut reader,
                &prefix,
                &mut prefix_pos,
                prefix_len,
                limits.max_line_bytes,
                &mut line_buf,
            ) {
                Ok(v) => v,
                Err(LineReadError::Io(e)) => {
                    return Err(GenomeError::io(e, Some(line_number + 1), None));
                }
                Err(LineReadError::TooLong) => {
                    line_number += 1;
                    return Err(GenomeError::new(
                        GenomeErrorKind::LineTooLong {
                            limit: limits.max_line_bytes,
                        },
                        Some(line_number),
                        None,
                    ));
                }
            };

            if !read_any {
                break;
            }
            line_number += 1;

            if line_buf.is_empty() || line_buf.starts_with(b"#") {
                continue;
            }

            let line_no = Some(line_number);
            let rec_idx = Some(records_read);
            let (chrom_bytes, size) = parse_genome_line(&line_buf)
                .map_err(|kind| GenomeError::new(kind, line_no, rec_idx))?;

            if records_read >= limits.max_records as u64 {
                return Err(GenomeError::new(
                    GenomeErrorKind::TooManyRecords {
                        limit: limits.max_records,
                    },
                    line_no,
                    rec_idx,
                ));
            }

            let chrom = std::str::from_utf8(chrom_bytes)
                .expect("validated printable ASCII chrom is valid UTF-8")
                .to_string();

            if by_name.contains_key(&chrom) {
                return Err(GenomeError::new(
                    GenomeErrorKind::DuplicateChrom,
                    line_no,
                    rec_idx,
                ));
            }

            let idx = entries.len();
            by_name.insert(chrom.clone(), idx);
            entries.push((chrom, size));
            records_read += 1;
        }

        if entries.is_empty() {
            return Err(GenomeError::new(GenomeErrorKind::EmptyGenome, None, None));
        }

        Ok(Self { entries, by_name })
    }

    /// Number of chromosomes in the genome table (always `>= 1`).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Always `false` for validated [`Genome`] tables.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up the length of `chrom` in `O(1)` time.
    pub fn get(&self, chrom: &str) -> Option<u64> {
        self.by_name.get(chrom).map(|&idx| self.entries[idx].1)
    }

    /// Look up both the insertion-order index and length of `chrom` in `O(1)` time.
    pub fn get_with_index(&self, chrom: &str) -> Option<(usize, u64)> {
        self.by_name
            .get(chrom)
            .map(|&idx| (idx, self.entries[idx].1))
    }

    /// All `(chrom, size)` entries in exact genome file insertion order.
    pub fn entries(&self) -> &[(String, u64)] {
        &self.entries
    }

    /// Deterministic map from canonical normalized contig name (`normalize_chrom`)
    /// to the lexicographically smallest raw chromosome name in this genome.
    pub fn canonical_index(&self) -> HashMap<String, String> {
        let mut index: HashMap<String, String> = HashMap::with_capacity(self.entries.len());
        for (chrom, _) in &self.entries {
            let norm = normalize_chrom(chrom);
            match index.get_mut(&norm) {
                Some(existing) => {
                    if chrom.as_bytes() < existing.as_bytes() {
                        existing.clear();
                        existing.push_str(chrom);
                    }
                }
                None => {
                    index.insert(norm, chrom.clone());
                }
            }
        }
        index
    }
}

/// Deterministic canonical contig normalization shared across Moonwater's
/// `chromMismatchPolicy` guardrails (`chr1` <-> `1`, `chrX` <-> `X`,
/// `chrM` <-> `MT`/`M`, case-insensitive).
///
/// 1. ASCII-lowercase `chrom`.
/// 2. If the lowercased string starts with `"chr"` and has length `> 3`, strip
///    the leading `"chr"`.
/// 3. Normalize mitochondrial alias `"mt"` to `"m"` so `"chrM"`, `"M"`, `"MT"`,
///    and `"chrMT"` all map to `"m"`.
pub fn normalize_chrom(chrom: &str) -> String {
    let lower = chrom.to_ascii_lowercase();
    let stripped = if lower.len() > 3 && lower.starts_with("chr") {
        &lower[3..]
    } else {
        lower.as_str()
    };
    if stripped == "mt" {
        "m".to_string()
    } else {
        stripped.to_string()
    }
}

fn parse_genome_line(line: &[u8]) -> Result<(&[u8], u64), GenomeErrorKind> {
    let mut fields = line.split(|&b| b == b'\t');
    let chrom = match fields.next() {
        Some(f) => f,
        None => return Err(GenomeErrorKind::TooFewFields { found: 0 }),
    };
    let size_raw = match fields.next() {
        Some(f) => f,
        None => return Err(GenomeErrorKind::TooFewFields { found: 1 }),
    };

    if !is_valid_chrom(chrom) {
        return Err(GenomeErrorKind::InvalidChrom);
    }
    let size = parse_u64_strict(size_raw).ok_or(GenomeErrorKind::InvalidSize)?;
    if size == 0 {
        return Err(GenomeErrorKind::InvalidSize);
    }
    Ok((chrom, size))
}

enum LineReadError {
    Io(io::Error),
    TooLong,
}

fn read_bounded_line<R: BufRead>(
    inner: &mut R,
    prefix: &[u8; MAGIC_LEN],
    prefix_pos: &mut usize,
    prefix_len: usize,
    cap: usize,
    line_buf: &mut Vec<u8>,
) -> Result<bool, LineReadError> {
    let mut any = false;

    if *prefix_pos < prefix_len {
        any = true;
        let slice = &prefix[*prefix_pos..prefix_len];
        let newline = slice.iter().position(|&b| b == b'\n');
        let take = newline.unwrap_or(slice.len());
        if take > cap {
            return Err(LineReadError::TooLong);
        }
        line_buf.extend_from_slice(&slice[..take]);
        match newline {
            Some(i) => {
                *prefix_pos += i + 1;
                strip_trailing_cr(line_buf);
                return Ok(true);
            }
            None => {
                *prefix_pos = prefix_len;
            }
        }
    }

    loop {
        let buf = fill(inner).map_err(LineReadError::Io)?;
        if buf.is_empty() {
            if !any {
                return Ok(false);
            }
            break;
        }
        any = true;
        let newline = buf.iter().position(|&b| b == b'\n');
        let take = newline.unwrap_or(buf.len());
        let new_len = line_buf
            .len()
            .checked_add(take)
            .ok_or(LineReadError::TooLong)?;
        if new_len > cap {
            return Err(LineReadError::TooLong);
        }
        line_buf.extend_from_slice(&buf[..take]);
        match newline {
            Some(i) => {
                inner.consume(i + 1);
                break;
            }
            None => inner.consume(take),
        }
    }
    strip_trailing_cr(line_buf);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn parses_chrom_sizes_and_fai_preserving_order() {
        let input = b"# header comment\n\nchr2\t200\t0\t60\t61\r\nchr1\t100\nchrM\t16569\r\n";
        let g = Genome::from_reader(BufReader::with_capacity(1, &input[..]), Limits::default())
            .unwrap();
        assert_eq!(g.len(), 3);
        assert_eq!(
            g.entries(),
            &[
                ("chr2".to_string(), 200),
                ("chr1".to_string(), 100),
                ("chrM".to_string(), 16569),
            ]
        );
        assert_eq!(g.get("chr1"), Some(100));
        assert_eq!(g.get_with_index("chr2"), Some((0, 200)));
        assert_eq!(g.get("chrX"), None);
    }

    #[test]
    fn rejects_invalid_genome_inputs() {
        // Compressed gzip magic
        let err =
            Genome::from_reader(&[0x1f, 0x8b, 0x08, 0x00][..], Limits::default()).unwrap_err();
        assert_eq!(err.kind(), GenomeErrorKind::CompressedInput);

        // Empty / comments only
        let err = Genome::from_reader(&b"# only comments\n\n"[..], Limits::default()).unwrap_err();
        assert_eq!(err.kind(), GenomeErrorKind::EmptyGenome);

        // Too few fields
        let err = Genome::from_reader(&b"chr1\n"[..], Limits::default()).unwrap_err();
        assert_eq!(err.kind(), GenomeErrorKind::TooFewFields { found: 1 });
        assert_eq!(err.line(), Some(1));
        assert_eq!(err.record_index(), Some(0));

        // Zero size
        let err = Genome::from_reader(&b"chr1\t0\n"[..], Limits::default()).unwrap_err();
        assert_eq!(err.kind(), GenomeErrorKind::InvalidSize);

        // Negative / non-numeric / overflow size
        assert_eq!(
            Genome::from_reader(&b"chr1\t-5\n"[..], Limits::default())
                .unwrap_err()
                .kind(),
            GenomeErrorKind::InvalidSize
        );
        assert_eq!(
            Genome::from_reader(&b"chr1\t99999999999999999999999\n"[..], Limits::default())
                .unwrap_err()
                .kind(),
            GenomeErrorKind::InvalidSize
        );

        // Invalid chrom (space / empty)
        assert_eq!(
            Genome::from_reader(&b"chr 1\t100\n"[..], Limits::default())
                .unwrap_err()
                .kind(),
            GenomeErrorKind::InvalidChrom
        );
        assert_eq!(
            Genome::from_reader(&b"\t100\n"[..], Limits::default())
                .unwrap_err()
                .kind(),
            GenomeErrorKind::InvalidChrom
        );

        // Duplicate chrom
        let err = Genome::from_reader(&b"chr1\t100\nchr2\t200\nchr1\t100\n"[..], Limits::default())
            .unwrap_err();
        assert_eq!(err.kind(), GenomeErrorKind::DuplicateChrom);
        assert_eq!(err.line(), Some(3));
        assert_eq!(err.record_index(), Some(2));

        // Limits
        let err =
            Genome::from_reader(&b"chr1\t100\nchr2\t200\n"[..], Limits::new(1024, 1)).unwrap_err();
        assert_eq!(err.kind(), GenomeErrorKind::TooManyRecords { limit: 1 });
        assert!(err.is_limit());

        let err = Genome::from_reader(&b"chr1\t100000\n"[..], Limits::new(4, 100)).unwrap_err();
        assert_eq!(err.kind(), GenomeErrorKind::LineTooLong { limit: 4 });
        assert!(err.is_limit());
    }

    #[test]
    fn normalizes_contigs_canonically() {
        assert_eq!(normalize_chrom("chr1"), "1");
        assert_eq!(normalize_chrom("1"), "1");
        assert_eq!(normalize_chrom("CHR1"), "1");
        assert_eq!(normalize_chrom("chrX"), "x");
        assert_eq!(normalize_chrom("X"), "x");
        assert_eq!(normalize_chrom("chrM"), "m");
        assert_eq!(normalize_chrom("MT"), "m");
        assert_eq!(normalize_chrom("chrMT"), "m");
        assert_eq!(normalize_chrom("M"), "m");
        assert_eq!(normalize_chrom("chr"), "chr");
    }
}
