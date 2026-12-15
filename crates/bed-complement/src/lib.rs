//! Moonwater Microtool: `moonwater.bed-complement`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-complement-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `full-reference-or-sort`; inputs `genome` (materialize-index), `intervals` (materialize-all); emission `on-port-eof` (pipelineBreaker: `true`,
//! volume: `preserving`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_complement::{
//!     complement_intervals, ChromMismatchPolicy, ChromOrder, Config, Limits,
//! };
//!
//! let genome: &[u8] = b"chr2\t100\nchr1\t50\nchr3\t30\n";
//! let intervals: &[u8] = b"chr1\t10\t20\nchr1\t15\t25\nchr2\t0\t100\n";
//! let mut out = Vec::new();
//! let config = Config::new(ChromOrder::Genome, ChromMismatchPolicy::Reject);
//! let report = complement_intervals(intervals, genome, &mut out, &config, &Limits::default())?;
//! assert_eq!(out, b"chr1\t0\t10\nchr1\t25\t50\nchr3\t0\t30\n");
//! assert_eq!(report.genome_chroms, 3);
//! assert_eq!(report.intervals_read, 3);
//! assert_eq!(report.emitted_records, 3);
//! assert_eq!(report.emitted_bases, 65);
//! # Ok::<(), moonwater_bed_complement::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, Write};

use moonwater_bedio::{
    normalize_chrom, write_bed3, BedReader, BedRecord, Error as BedIoError, Genome, GenomeError,
    Limits as BedIoLimits,
};

/// Chromosome emission order for `moonwater.bed-complement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromOrder {
    /// Emit chromosomes in exact `genome` file insertion order (matching `bedtools complement`).
    #[default]
    Genome,
    /// Emit chromosomes in ascending ASCII byte order (`chrom.as_bytes()`).
    Lexicographic,
}

impl ChromOrder {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChromOrder::Genome => "genome",
            ChromOrder::Lexicographic => "lexicographic",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "genome" => Ok(ChromOrder::Genome),
            "lexicographic" => Ok(ChromOrder::Lexicographic),
            other => Err(Error::InvalidConfig(format!(
                "invalid chromOrder `{other}` (expected `genome` or `lexicographic`)"
            ))),
        }
    }
}

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// `intervals` and `genome` (e.g. `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with [`Error::ChromNamingMismatch`] when `intervals` is
    /// non-empty, shares 0 exact chromosomes with `genome`, and at least one
    /// contig matches after canonical normalization.
    #[default]
    Reject,
    /// Bypass the naming-convention guardrail; unknown contigs still fail with
    /// [`Error::UnknownChrom`].
    Ignore,
}

impl ChromMismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChromMismatchPolicy::Reject => "reject",
            ChromMismatchPolicy::Ignore => "ignore",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "reject" => Ok(ChromMismatchPolicy::Reject),
            "ignore" => Ok(ChromMismatchPolicy::Ignore),
            other => Err(Error::InvalidConfig(format!(
                "invalid chromMismatchPolicy `{other}` (expected `reject` or `ignore`)"
            ))),
        }
    }
}

/// Scientific configuration for `moonwater.bed-complement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    pub chrom_order: ChromOrder,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
}

impl Config {
    pub const fn new(chrom_order: ChromOrder, chrom_mismatch_policy: ChromMismatchPolicy) -> Self {
        Self {
            chrom_order,
            chrom_mismatch_policy,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Enforced independently per
/// input stream (`intervals` and `genome`) to bound memory without altering
/// scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single input line.
    pub max_line_bytes: usize,
    /// Maximum number of entries permitted per input stream (`genome` or `intervals`).
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = BedIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = BedIoLimits::DEFAULT_MAX_RECORDS;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}

/// Exact execution summary returned alongside the canonical BED3 complement stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ComplementReport {
    pub genome_chroms: u64,
    pub intervals_read: u64,
    pub emitted_records: u64,
    pub emitted_bases: u64,
}

/// Structured error returned by `moonwater.bed-complement`.
#[derive(Debug)]
pub enum Error {
    /// Malformed BED3+ input, compressed input, limit exceeded in `bedio`, or I/O error on a port.
    BedIo {
        port: &'static str,
        source: BedIoError,
    },
    /// Malformed `.chrom.sizes` / `.fa.fai` input, compressed input, limit exceeded, or I/O error on `genome`.
    Genome(GenomeError),
    /// `intervals` and `genome` share 0 exact chromosomes while at least one pair
    /// matches after canonical contig normalization under [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        intervals_chrom: String,
        genome_chrom: String,
    },
    /// An interval references a chromosome absent from `genome`.
    UnknownChrom {
        chrom: String,
        line: u64,
        record: u64,
    },
    /// An interval's `end` coordinate exceeds the chromosome length in `genome`.
    CoordinateOutOfBounds {
        chrom: String,
        end: u64,
        chrom_size: u64,
        line: u64,
        record: u64,
    },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Cumulative emitted base count overflowed `u64`.
    Overflow,
    /// Output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::BedIo { source, .. } => source.is_limit(),
            Error::Genome(source) => source.is_limit(),
            Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::CoordinateOutOfBounds { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedIo { port, source } => write!(f, "port `{port}`: {source}"),
            Error::Genome(source) => write!(f, "port `genome`: {source}"),
            Error::ChromNamingMismatch {
                intervals_chrom,
                genome_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: intervals and genome share 0 exact chromosomes, \
                 but intervals `{intervals_chrom}` and genome `{genome_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::UnknownChrom {
                chrom,
                line,
                record,
            } => write!(
                f,
                "port `intervals`: chromosome `{chrom}` not found in genome (line {line}) (record {record})"
            ),
            Error::CoordinateOutOfBounds {
                chrom,
                end,
                chrom_size,
                line,
                record,
            } => write!(
                f,
                "port `intervals`: interval end {end} exceeds genome size {chrom_size} for `{chrom}` (line {line}) (record {record})"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "cumulative emitted base count overflowed u64"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BedIo { source, .. } => Some(source),
            Error::Genome(source) => Some(source),
            Error::Io(err) => Some(err),
            Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::CoordinateOutOfBounds { .. }
            | Error::InvalidConfig(_)
            | Error::Overflow => None,
        }
    }
}

/// Merge sorted half-open `[start, end)` intervals in-place into strictly disjoint
/// canonical intervals (`next.start <= cur.end` merges overlapping and book-ended intervals).
fn merge_sorted_in_place(intervals: &mut Vec<(u64, u64)>) {
    if intervals.len() <= 1 {
        return;
    }
    let mut write_idx: usize = 0;
    for read_idx in 1..intervals.len() {
        let (start, end) = intervals[read_idx];
        let cur_end = &mut intervals[write_idx].1;
        if start <= *cur_end {
            if end > *cur_end {
                *cur_end = end;
            }
        } else {
            write_idx += 1;
            intervals[write_idx] = (start, end);
        }
    }
    intervals.truncate(write_idx + 1);
}

fn update_min_mismatch(
    min_mismatch: &mut Option<(String, String)>,
    intervals_chrom: &str,
    genome_chrom: &str,
) {
    let replace = match min_mismatch {
        None => true,
        Some((cur_i, cur_g)) => {
            (intervals_chrom.as_bytes(), genome_chrom.as_bytes())
                < (cur_i.as_bytes(), cur_g.as_bytes())
        }
    };
    if replace {
        *min_mismatch = Some((intervals_chrom.to_string(), genome_chrom.to_string()));
    }
}

enum RecordValidationError {
    UnknownChrom {
        chrom: String,
        line: u64,
        record: u64,
    },
    CoordinateOutOfBounds {
        chrom: String,
        end: u64,
        chrom_size: u64,
        line: u64,
        record: u64,
    },
}

/// Compute the exact genomic complement `[0, L_c) \ union(intervals_c)` for
/// unsorted plain-text BED3+ `intervals_reader` against `genome_reader`, writing
/// canonical sorted disjoint BED3 to `writer`.
///
/// Time: `O(B_g + B_i + N log N)`.
/// Space: `O(G + N)`, bounded by `limits`.
pub fn complement_intervals<RI: BufRead, RG: BufRead, W: Write>(
    intervals_reader: RI,
    genome_reader: RG,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<ComplementReport, Error> {
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);

    // 1. Parse and validate the entire genome chromosome-size table.
    let genome = Genome::from_reader(genome_reader, bed_limits).map_err(Error::Genome)?;
    let check_mismatch = config.chrom_mismatch_policy == ChromMismatchPolicy::Reject;
    let genome_norm = if check_mismatch {
        Some(genome.canonical_index())
    } else {
        None
    };

    // 2. Parse and validate all BED3+ intervals before emitting any output bytes.
    let mut bed = BedReader::with_limits(intervals_reader, bed_limits);
    let mut record = BedRecord::default();
    let mut per_chrom: Vec<Vec<(u64, u64)>> = vec![Vec::new(); genome.len()];

    let mut matched_exact = false;
    let mut min_mismatch: Option<(String, String)> = None;
    let mut first_record_err: Option<RecordValidationError> = None;

    while bed
        .read_record(&mut record)
        .map_err(|source| Error::BedIo {
            port: "intervals",
            source,
        })?
    {
        let line = bed.lines_read();
        let rec_idx = bed.records_read() - 1;

        match genome.get_with_index(&record.chrom) {
            Some((chrom_idx, chrom_size)) => {
                matched_exact = true;
                if record.end > chrom_size {
                    if first_record_err.is_none() {
                        first_record_err = Some(RecordValidationError::CoordinateOutOfBounds {
                            chrom: record.chrom.clone(),
                            end: record.end,
                            chrom_size,
                            line,
                            record: rec_idx,
                        });
                    }
                } else if first_record_err.is_none() {
                    per_chrom[chrom_idx].push((record.start, record.end));
                }
            }
            None => {
                if let Some(ref norm_map) = genome_norm {
                    if !matched_exact {
                        let norm = normalize_chrom(&record.chrom);
                        if let Some(genome_chrom) = norm_map.get(&norm) {
                            update_min_mismatch(&mut min_mismatch, &record.chrom, genome_chrom);
                        }
                    }
                }
                if first_record_err.is_none() {
                    first_record_err = Some(RecordValidationError::UnknownChrom {
                        chrom: record.chrom.clone(),
                        line,
                        record: rec_idx,
                    });
                }
            }
        }
    }
    let intervals_read = bed.records_read();

    // 3. Evaluate fail-closed reference-build guardrails before emitting any output.
    if intervals_read > 0 && !matched_exact && check_mismatch {
        if let Some((intervals_chrom, genome_chrom)) = min_mismatch {
            return Err(Error::ChromNamingMismatch {
                intervals_chrom,
                genome_chrom,
            });
        }
    }
    if let Some(err) = first_record_err {
        return Err(match err {
            RecordValidationError::UnknownChrom {
                chrom,
                line,
                record,
            } => Error::UnknownChrom {
                chrom,
                line,
                record,
            },
            RecordValidationError::CoordinateOutOfBounds {
                chrom,
                end,
                chrom_size,
                line,
                record,
            } => Error::CoordinateOutOfBounds {
                chrom,
                end,
                chrom_size,
                line,
                record,
            },
        });
    }

    // 4. Determine chromosome emission order.
    let mut order: Vec<usize> = (0..genome.len()).collect();
    if config.chrom_order == ChromOrder::Lexicographic {
        let entries = genome.entries();
        order.sort_unstable_by(|&a, &b| entries[a].0.as_bytes().cmp(entries[b].0.as_bytes()));
    }

    // 5. Merge per-chromosome intervals and emit exact complement [0, L_c) \ union_i [s_i, e_i).
    let mut emitted_records: u64 = 0;
    let mut emitted_bases: u64 = 0;

    for chrom_idx in order {
        let (ref chrom, chrom_size) = genome.entries()[chrom_idx];
        let ivs = &mut per_chrom[chrom_idx];
        ivs.sort_unstable();
        merge_sorted_in_place(ivs);

        let mut cursor: u64 = 0;
        for &(start, end) in ivs.iter() {
            if cursor < start {
                write_bed3(&mut writer, chrom, cursor, start).map_err(|source| Error::BedIo {
                    port: "complement",
                    source,
                })?;
                emitted_records += 1;
                emitted_bases = emitted_bases
                    .checked_add(start - cursor)
                    .ok_or(Error::Overflow)?;
            }
            cursor = end;
        }
        if cursor < chrom_size {
            write_bed3(&mut writer, chrom, cursor, chrom_size).map_err(|source| Error::BedIo {
                port: "complement",
                source,
            })?;
            emitted_records += 1;
            emitted_bases = emitted_bases
                .checked_add(chrom_size - cursor)
                .ok_or(Error::Overflow)?;
        }
    }

    writer.flush().map_err(Error::Io)?;

    Ok(ComplementReport {
        genome_chroms: genome.len() as u64,
        intervals_read,
        emitted_records,
        emitted_bases,
    })
}

/// Parse scientific configuration JSON for `moonwater.bed-complement` v0.1.0.
///
/// Accepts a JSON object with optional `"chromOrder"` (`"genome"` | `"lexicographic"`,
/// default `"genome"`) and `"chromMismatchPolicy"` (`"reject"` | `"ignore"`, default
/// `"reject"`). Rejects unknown keys, duplicate keys, wrong JSON types, invalid values,
/// non-object JSON, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut chrom_order: Option<ChromOrder> = None;
    let mut chrom_mismatch_policy: Option<ChromMismatchPolicy> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "chromOrder" => {
                    if chrom_order.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `chromOrder`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    chrom_order = Some(ChromOrder::parse(&raw)?);
                }
                "chromMismatchPolicy" => {
                    if chrom_mismatch_policy.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `chromMismatchPolicy`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    chrom_mismatch_policy = Some(ChromMismatchPolicy::parse(&raw)?);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(b',') => {
                    p.pos += 1;
                }
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config object".to_string(),
                    ));
                }
            }
        }
    }

    p.expect_byte(b'}')?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config object".to_string(),
        ));
    }

    Ok(Config::new(
        chrom_order.unwrap_or_default(),
        chrom_mismatch_policy.unwrap_or_default(),
    ))
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` at byte {}",
                expected as char, self.pos
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape in config string".to_string())
                    })?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in config string".to_string(),
                            ));
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".to_string(),
                    ));
                }
                other => {
                    if other < 0x80 {
                        out.push(other as char);
                    } else {
                        let start = self.pos - 1;
                        let tail = std::str::from_utf8(&self.bytes[start..])
                            .map_err(|_| Error::InvalidConfig("invalid UTF-8".to_string()))?;
                        let ch = tail.chars().next().expect("non-empty UTF-8");
                        self.pos = start + ch.len_utf8();
                        out.push(ch);
                    }
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config".to_string(),
        ))
    }
}
