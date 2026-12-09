//! Moonwater Microtool: `moonwater.vcf-bed-intersect`
//! Version: `0.1.0`
//! Contract: `specs/tools/vcf-bed-intersect-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio`, `moonwater-bedio` (internal, 0 external dependencies)
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_vcf_bed_intersect::{
//!     intersect_vcf_bed, ChromMismatchPolicy, Config, Limits, Mode,
//! };
//!
//! let bed: &[u8] = b"chr1\t11\t20\texon1\n";
//! let vcf: &[u8] = b"##fileformat=VCFv4.2\n\
//!                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
//!                    chr1\t10\trs_del\tATG\tA\t90\tPASS\t.\n\
//!                    chr1\t11\trs_adj\tC\tT\t80\tPASS\t.\n";
//! let mut out = Vec::new();
//! let config = Config::new(Mode::Keep, ChromMismatchPolicy::Reject);
//! let report = intersect_vcf_bed(vcf, bed, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.bed_records, 1);
//! assert_eq!(report.vcf_records_read, 2);
//! assert_eq!(report.vcf_records_kept, 1);
//! assert_eq!(report.vcf_records_dropped, 1);
//! assert_eq!(
//!     out,
//!     b"##fileformat=VCFv4.2\n\
//!       #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
//!       chr1\t10\trs_del\tATG\tA\t90\tPASS\t.\n"
//! );
//! # Ok::<(), moonwater_vcf_bed_intersect::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead, Write};

use moonwater_bedio::{BedReader, BedRecord, Error as BedIoError, Limits as BedIoLimits};
use moonwater_vcfio::{Error as VcfIoError, Limits as VcfIoLimits, VcfReader, VcfRecord};

/// Overlap filtering mode for `moonwater.vcf-bed-intersect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Emit VCF records whose `REF` span overlaps at least one BED interval.
    #[default]
    Keep,
    /// Emit VCF records whose `REF` span overlaps no BED interval.
    Exclude,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Keep => "keep",
            Mode::Exclude => "exclude",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "keep" => Ok(Mode::Keep),
            "exclude" => Ok(Mode::Exclude),
            other => Err(Error::InvalidConfig(format!(
                "invalid mode `{other}` (expected `keep` or `exclude`)"
            ))),
        }
    }
}

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// VCF and BED (e.g. `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Reject with [`Error::ChromNamingMismatch`] and 0 output bytes when VCF
    /// and BED are both non-empty, share 0 exact chromosomes, and at least one
    /// pair matches after canonical contig normalization.
    #[default]
    Reject,
    /// Bypass the contig-naming guardrail and filter strictly by exact names.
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

/// Scientific configuration for `moonwater.vcf-bed-intersect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    pub mode: Mode,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
}

impl Config {
    pub const fn new(mode: Mode, chrom_mismatch_policy: ChromMismatchPolicy) -> Self {
        Self {
            mode,
            chrom_mismatch_policy,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Enforced independently per
/// input stream (`regions` and `variants`) to bound memory without changing
/// scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single BED or VCF input line.
    pub max_line_bytes: usize,
    /// Maximum number of records permitted per input stream (`regions` or `variants`).
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = VcfIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = VcfIoLimits::DEFAULT_MAX_RECORDS;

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

/// Exact accounting summary returned alongside the filtered VCF 4.x byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IntersectReport {
    pub bed_records: u64,
    pub vcf_records_read: u64,
    pub vcf_records_kept: u64,
    pub vcf_records_dropped: u64,
}

/// Structured error returned by `moonwater.vcf-bed-intersect`.
#[derive(Debug)]
pub enum Error {
    /// Malformed BED3+ input on port `regions`, compressed input, limit exceeded in `bedio`, or reader I/O error.
    BedIo(BedIoError),
    /// Malformed VCF 4.x input on port `variants`, compressed input, limit exceeded in `vcfio`, or reader I/O error.
    VcfIo(VcfIoError),
    /// VCF and BED share 0 exact chromosomes while at least one pair matches
    /// after canonical contig normalization under [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        vcf_chrom: String,
        bed_chrom: String,
    },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// VCF `REF` span `POS - 1 + REF.len()` overflowed `u64`.
    Overflow,
    /// Underlying output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::BedIo(err) => err.is_limit(),
            Error::VcfIo(err) => err.is_limit(),
            Error::ChromNamingMismatch { .. } | Error::InvalidConfig(_) | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedIo(err) => write!(f, "port `regions`: {err}"),
            Error::VcfIo(err) => write!(f, "port `variants`: {err}"),
            Error::ChromNamingMismatch {
                vcf_chrom,
                bed_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: VCF and BED share 0 exact chromosomes, \
                 but VCF `{vcf_chrom}` and BED `{bed_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "VCF REF span (POS - 1 + REF.len()) overflowed u64"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BedIo(err) => Some(err),
            Error::VcfIo(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::ChromNamingMismatch { .. } | Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

/// Deterministic canonical contig normalization used by the
/// [`ChromMismatchPolicy::Reject`] silent-mismatch guardrail.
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

/// Exact `O(log N)` half-open overlap test `[start, end)` against strictly disjoint
/// sorted intervals `union`.
fn overlaps_union(union: &[(u64, u64)], start: u64, end: u64) -> bool {
    let idx = union.partition_point(|&(_, b_end)| b_end <= start);
    idx < union.len() && union[idx].0 < end
}

fn write_vcf_header<W: Write>(writer: &mut W, header_lines: &[Vec<u8>]) -> Result<(), Error> {
    for line in header_lines {
        writer.write_all(line).map_err(Error::Io)?;
        writer.write_all(b"\n").map_err(Error::Io)?;
    }
    Ok(())
}

fn update_min_mismatch(
    min_mismatch: &mut Option<(String, String)>,
    vcf_chrom: &str,
    bed_chrom: &str,
) {
    let replace = match min_mismatch {
        None => true,
        Some((cur_v, cur_b)) => {
            (vcf_chrom.as_bytes(), bed_chrom.as_bytes()) < (cur_v.as_bytes(), cur_b.as_bytes())
        }
    };
    if replace {
        *min_mismatch = Some((vcf_chrom.to_string(), bed_chrom.to_string()));
    }
}

/// Filter plain-text VCF 4.x variants (`variants_reader`) against unsorted
/// plain-text BED3+ intervals (`regions_reader`) using exact `REF`-span
/// coordinate overlap `[POS - 1, POS - 1 + REF.len())`, writing verbatim VCF
/// header lines and matching data rows (normalized to `\n`) to `writer`.
///
/// Time: `O(B_v + B_r + N_r log N_r + N_v log N_r)`.
/// Space: `O(H + L_max + N_r)` in `keep` mode, `chromMismatchPolicy = ignore`,
/// and matched `exclude` runs.
pub fn intersect_vcf_bed<RV: BufRead, RR: BufRead, W: Write>(
    variants_reader: RV,
    regions_reader: RR,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<IntersectReport, Error> {
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);

    // 1. Parse and validate all BED3+ intervals from `regions`.
    let mut bed_reader = BedReader::with_limits(regions_reader, bed_limits);
    let mut bed_rec = BedRecord::default();
    let mut bed_by_chrom: HashMap<String, Vec<(u64, u64)>> = HashMap::new();

    while bed_reader.read_record(&mut bed_rec).map_err(Error::BedIo)? {
        if let Some(ivs) = bed_by_chrom.get_mut(bed_rec.chrom.as_str()) {
            ivs.push((bed_rec.start, bed_rec.end));
        } else {
            bed_by_chrom.insert(bed_rec.chrom.clone(), vec![(bed_rec.start, bed_rec.end)]);
        }
    }
    let bed_records = bed_reader.records_read();

    // Sort and merge BED intervals per chromosome into canonical strictly disjoint unions.
    for ivs in bed_by_chrom.values_mut() {
        ivs.sort_unstable();
        merge_sorted_in_place(ivs);
    }

    // Build deterministic normalized -> lexicographically smallest raw BED chrom index
    // only when the silent-mismatch guardrail is active and BED is non-empty.
    let check_mismatch =
        config.chrom_mismatch_policy == ChromMismatchPolicy::Reject && bed_records > 0;
    let mut bed_norm_to_min_chrom: HashMap<String, String> = HashMap::new();
    if check_mismatch {
        for chrom in bed_by_chrom.keys() {
            let norm = normalize_chrom(chrom);
            match bed_norm_to_min_chrom.get_mut(&norm) {
                Some(existing) => {
                    if chrom.as_bytes() < existing.as_bytes() {
                        existing.clear();
                        existing.push_str(chrom);
                    }
                }
                None => {
                    bed_norm_to_min_chrom.insert(norm, chrom.clone());
                }
            }
        }
    }

    // 2. Open and validate VCF 4.x header from `variants`.
    let mut vcf_reader =
        VcfReader::with_limits(variants_reader, vcf_limits).map_err(Error::VcfIo)?;
    let mut vcf_rec = VcfRecord::default();

    let mut header_written = false;
    let mut shared_exact = false;
    let mut min_mismatch: Option<(String, String)> = None;
    let mut buffered_excluded: Vec<u8> = Vec::new();

    // When mismatch rejection cannot trigger, emit header immediately and stream in O(L_max).
    if !check_mismatch {
        write_vcf_header(&mut writer, &vcf_reader.header().header_lines)?;
        header_written = true;
    }

    let mut vcf_records_kept: u64 = 0;
    let mut vcf_records_dropped: u64 = 0;

    while vcf_reader.read_record(&mut vcf_rec).map_err(Error::VcfIo)? {
        // Exact 1-based VCF POS + REF.len() -> 0-based half-open [v_start, v_end).
        let v_start = vcf_rec.pos - 1;
        let v_end = v_start
            .checked_add(vcf_rec.ref_allele.len() as u64)
            .ok_or(Error::Overflow)?;

        let overlaps = match bed_by_chrom.get(vcf_rec.chrom.as_str()) {
            Some(union) => {
                if check_mismatch && !shared_exact {
                    shared_exact = true;
                    min_mismatch = None;
                    if !header_written {
                        write_vcf_header(&mut writer, &vcf_reader.header().header_lines)?;
                        header_written = true;
                    }
                    if !buffered_excluded.is_empty() {
                        writer.write_all(&buffered_excluded).map_err(Error::Io)?;
                        buffered_excluded.clear();
                        buffered_excluded.shrink_to_fit();
                    }
                }
                overlaps_union(union, v_start, v_end)
            }
            None => {
                if check_mismatch && !shared_exact {
                    let norm = normalize_chrom(&vcf_rec.chrom);
                    if let Some(bed_chrom) = bed_norm_to_min_chrom.get(&norm) {
                        update_min_mismatch(&mut min_mismatch, &vcf_rec.chrom, bed_chrom);
                    }
                }
                false
            }
        };

        let keep = match config.mode {
            Mode::Keep => overlaps,
            Mode::Exclude => !overlaps,
        };

        if keep {
            vcf_records_kept += 1;
            if header_written {
                writer
                    .write_all(vcf_reader.last_line())
                    .map_err(Error::Io)?;
                writer.write_all(b"\n").map_err(Error::Io)?;
            } else {
                // Only reachable in Mode::Exclude while check_mismatch && !shared_exact.
                buffered_excluded.extend_from_slice(vcf_reader.last_line());
                buffered_excluded.push(b'\n');
            }
        } else {
            vcf_records_dropped += 1;
        }
    }

    let vcf_records_read = vcf_reader.records_read();

    // 3. Finalize mismatch check before writing any deferred header/rows (0 bytes leaked on error).
    if check_mismatch && vcf_records_read > 0 && !shared_exact {
        if let Some((vcf_chrom, bed_chrom)) = min_mismatch {
            return Err(Error::ChromNamingMismatch {
                vcf_chrom,
                bed_chrom,
            });
        }
    }

    if !header_written {
        write_vcf_header(&mut writer, &vcf_reader.header().header_lines)?;
        if !buffered_excluded.is_empty() {
            writer.write_all(&buffered_excluded).map_err(Error::Io)?;
        }
    }

    writer.flush().map_err(Error::Io)?;

    Ok(IntersectReport {
        bed_records,
        vcf_records_read,
        vcf_records_kept,
        vcf_records_dropped,
    })
}

/// Parse scientific configuration JSON for `moonwater.vcf-bed-intersect` v0.1.0.
///
/// Requires an exact JSON object containing `"mode"` (`"keep"` or `"exclude"`)
/// and `"chromMismatchPolicy"` (`"reject"` or `"ignore"`). Rejects missing
/// keys, unknown keys, duplicate keys, non-string values, non-object JSON,
/// invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut mode: Option<Mode> = None;
    let mut chrom_mismatch_policy: Option<ChromMismatchPolicy> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "mode" => {
                    if mode.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `mode`".to_string()));
                    }
                    let raw = p.parse_string()?;
                    mode = Some(Mode::parse(&raw)?);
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

    let mode =
        mode.ok_or_else(|| Error::InvalidConfig("missing required key `mode`".to_string()))?;
    let chrom_mismatch_policy = chrom_mismatch_policy.ok_or_else(|| {
        Error::InvalidConfig("missing required key `chromMismatchPolicy`".to_string())
    })?;
    Ok(Config::new(mode, chrom_mismatch_policy))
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
