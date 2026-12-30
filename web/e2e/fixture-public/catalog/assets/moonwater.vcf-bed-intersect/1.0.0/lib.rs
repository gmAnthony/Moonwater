//! Moonwater Microtool: `moonwater.vcf-bed-intersect`
//! Version: `1.0.0`
//! Contract: `specs/tools/vcf-bed-intersect-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio`, `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `regions` (materialize-index), `variants` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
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
use std::io::{self, BufRead, Read, Write};
use std::sync::{Arc, Mutex};

use moonwater_bedio::{
    BedReader, BedRecord, Error as BedIoError, Limits as BedIoLimits, PushBedDecoder, PushBedError,
};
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
    /// When `true`, expand symbolic/SV records using `INFO/END` (`[POS - 1, END)`)
    /// and test both local and mate breakends for VCF 4.x `BND` bracketed alleles.
    /// Defaults to `false` (preserving exact `1.0.0` `REF`-span behavior).
    pub use_sv_end: bool,
}

impl Config {
    pub const fn new(mode: Mode, chrom_mismatch_policy: ChromMismatchPolicy) -> Self {
        Self {
            mode,
            chrom_mismatch_policy,
            use_sv_end: false,
        }
    }

    /// Return a copy of this configuration with opt-in SV `INFO/END` and `BND` mate overlap enabled/disabled.
    pub const fn with_use_sv_end(mut self, use_sv_end: bool) -> Self {
        self.use_sv_end = use_sv_end;
        self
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

struct IntersectEngine {
    config: Config,
    bed_records: u64,
    bed_by_chrom: HashMap<String, Vec<(u64, u64)>>,
    check_mismatch: bool,
    bed_norm_to_min_chrom: HashMap<String, String>,
    header_written: bool,
    shared_exact: bool,
    min_mismatch: Option<(String, String)>,
    buffered_excluded: Vec<u8>,
    vcf_records_kept: u64,
    vcf_records_dropped: u64,
}

impl IntersectEngine {
    fn from_regions<RR: BufRead>(
        regions_reader: RR,
        bed_limits: BedIoLimits,
        config: Config,
    ) -> Result<Self, Error> {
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

        Ok(Self {
            config,
            bed_records,
            bed_by_chrom,
            check_mismatch,
            bed_norm_to_min_chrom,
            header_written: false,
            shared_exact: false,
            min_mismatch: None,
            buffered_excluded: Vec::new(),
            vcf_records_kept: 0,
            vcf_records_dropped: 0,
        })
    }

    fn on_header_ready<W: Write>(
        &mut self,
        header_lines: &[Vec<u8>],
        writer: &mut W,
    ) -> Result<(), Error> {
        // When mismatch rejection cannot trigger, emit header immediately and stream in O(L_max).
        if !self.check_mismatch && !self.header_written {
            write_vcf_header(writer, header_lines)?;
            self.header_written = true;
        }
        Ok(())
    }
}

fn extract_info_field(raw_line: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(raw_line).ok()?;
    text.split('\t').nth(7)
}

fn parse_info_end(info: &str) -> Option<u64> {
    if info == "." {
        return None;
    }
    for entry in info.split(';') {
        if let Some(val) = entry.strip_prefix("END=") {
            if let Ok(end_pos) = val.parse::<u64>() {
                return Some(end_pos);
            }
        }
    }
    None
}

fn has_info_svtype(info: &str) -> bool {
    if info == "." {
        return false;
    }
    info.split(';').any(|entry| {
        entry
            .strip_prefix("SVTYPE=")
            .is_some_and(|v| !v.is_empty() && v != ".")
    })
}

fn is_symbolic_allele(alt: &str) -> bool {
    alt.len() >= 3 && alt.starts_with('<') && alt.ends_with('>')
}

/// Parse a VCF 4.x §5.4 bracketed breakend (BND) mate coordinate (`t[chr:pos[`,
/// `t]chr:pos]`, `[chr:pos[t`, `]chr:pos]t`), splitting on the last `:` so contigs
/// containing colons are handled safely. Returns `Some((mate_chrom, mate_pos_1based))`.
pub fn parse_bnd_mate(alt: &str) -> Option<(&str, u64)> {
    let bracket = if alt.contains('[') {
        '['
    } else if alt.contains(']') {
        ']'
    } else {
        return None;
    };
    let other = if bracket == '[' { ']' } else { '[' };
    if alt.contains(other) {
        return None;
    }
    let first = alt.find(bracket)?;
    let rest = &alt[first + 1..];
    let rel_second = rest.find(bracket)?;
    let second = first + 1 + rel_second;
    // Reject extra bracket occurrences.
    if alt[second + 1..].contains(bracket) {
        return None;
    }
    let prefix = &alt[..first];
    let suffix = &alt[second + 1..];
    // VCF 4.x BND requires tether sequence on one side only (`t[p[` or `[p[t`).
    if prefix.is_empty() == suffix.is_empty() {
        return None;
    }
    let interior = &alt[first + 1..second];
    let (mate_chrom, pos_str) = interior.rsplit_once(':')?;
    if mate_chrom.is_empty() {
        return None;
    }
    let mate_pos = pos_str.parse::<u64>().ok()?;
    if mate_pos == 0 {
        return None;
    }
    Some((mate_chrom, mate_pos))
}

impl IntersectEngine {
    fn check_interval_overlap<W: Write>(
        &mut self,
        header_lines: &[Vec<u8>],
        chrom: &str,
        start: u64,
        end: u64,
        writer: &mut W,
    ) -> Result<bool, Error> {
        match self.bed_by_chrom.get(chrom) {
            Some(union) => {
                let hit = overlaps_union(union, start, end);
                if self.check_mismatch && !self.shared_exact {
                    self.shared_exact = true;
                    self.min_mismatch = None;
                    if !self.header_written {
                        write_vcf_header(writer, header_lines)?;
                        self.header_written = true;
                    }
                    if !self.buffered_excluded.is_empty() {
                        writer
                            .write_all(&self.buffered_excluded)
                            .map_err(Error::Io)?;
                        self.buffered_excluded.clear();
                        self.buffered_excluded.shrink_to_fit();
                    }
                }
                Ok(hit)
            }
            None => {
                if self.check_mismatch && !self.shared_exact {
                    let norm = normalize_chrom(chrom);
                    if let Some(bed_chrom) = self.bed_norm_to_min_chrom.get(&norm) {
                        update_min_mismatch(&mut self.min_mismatch, chrom, bed_chrom);
                    }
                }
                Ok(false)
            }
        }
    }

    fn observe_record<W: Write>(
        &mut self,
        header_lines: &[Vec<u8>],
        vcf_rec: &VcfRecord,
        raw_line: &[u8],
        writer: &mut W,
    ) -> Result<(), Error> {
        // Exact 1-based VCF POS + REF.len() -> 0-based half-open [v_start, v_end).
        let v_start = vcf_rec.pos - 1;
        let default_end = v_start
            .checked_add(vcf_rec.ref_allele.len() as u64)
            .ok_or(Error::Overflow)?;

        let overlaps = if !self.config.use_sv_end {
            self.check_interval_overlap(header_lines, &vcf_rec.chrom, v_start, default_end, writer)?
        } else {
            let info = extract_info_field(raw_line).unwrap_or(".");
            let mut any_symbolic = false;
            let mut bnd_mates: Vec<(&str, u64)> = Vec::new();
            if vcf_rec.alt_raw != "." {
                for alt in vcf_rec.alt_raw.split(',') {
                    if is_symbolic_allele(alt) {
                        any_symbolic = true;
                    } else if let Some(mate) = parse_bnd_mate(alt) {
                        bnd_mates.push(mate);
                    }
                }
            }

            let local_end = if any_symbolic || (has_info_svtype(info) && bnd_mates.is_empty()) {
                match parse_info_end(info) {
                    Some(end_pos) if end_pos >= vcf_rec.pos => end_pos,
                    _ => default_end,
                }
            } else {
                default_end
            };

            let mut hit = self.check_interval_overlap(
                header_lines,
                &vcf_rec.chrom,
                v_start,
                local_end,
                writer,
            )?;
            for (mate_chrom, mate_pos) in bnd_mates {
                let mate_hit = self.check_interval_overlap(
                    header_lines,
                    mate_chrom,
                    mate_pos - 1,
                    mate_pos,
                    writer,
                )?;
                hit = hit || mate_hit;
            }
            hit
        };

        let keep = match self.config.mode {
            Mode::Keep => overlaps,
            Mode::Exclude => !overlaps,
        };

        if keep {
            self.vcf_records_kept += 1;
            if self.header_written {
                writer.write_all(raw_line).map_err(Error::Io)?;
                writer.write_all(b"\n").map_err(Error::Io)?;
            } else {
                // Only reachable in Mode::Exclude while check_mismatch && !shared_exact.
                self.buffered_excluded.extend_from_slice(raw_line);
                self.buffered_excluded.push(b'\n');
            }
        } else {
            self.vcf_records_dropped += 1;
        }
        Ok(())
    }

    fn finalize<W: Write>(
        self,
        header_lines: &[Vec<u8>],
        vcf_records_read: u64,
        writer: &mut W,
    ) -> Result<IntersectReport, Error> {
        // Finalize mismatch check before writing any deferred header/rows (0 bytes leaked on error).
        if self.check_mismatch && vcf_records_read > 0 && !self.shared_exact {
            if let Some((vcf_chrom, bed_chrom)) = self.min_mismatch {
                return Err(Error::ChromNamingMismatch {
                    vcf_chrom,
                    bed_chrom,
                });
            }
        }

        if !self.header_written {
            write_vcf_header(writer, header_lines)?;
            if !self.buffered_excluded.is_empty() {
                writer
                    .write_all(&self.buffered_excluded)
                    .map_err(Error::Io)?;
            }
        }

        Ok(IntersectReport {
            bed_records: self.bed_records,
            vcf_records_read,
            vcf_records_kept: self.vcf_records_kept,
            vcf_records_dropped: self.vcf_records_dropped,
        })
    }
}

/// Record-level `moonwater.vcf-bed-intersect` filter stage for fused single-pass
/// VCF pipelines (Constitution Article 13 Phase E).
///
/// Shares 100% of BED3+ interval union indexing, exact `REF`/SV `END`/`BND`
/// coordinate overlap, and `chromMismatchPolicy` detection with [`intersect_vcf_bed`]
/// without intermediate VCF serialization or re-parsing.
pub struct VcfBedIntersectRecordStage {
    engine: IntersectEngine,
    vcf_records_read: u64,
}

impl VcfBedIntersectRecordStage {
    /// Parse and index `regions_reader` and construct a record-level BED intersect stage.
    pub fn new<RR: BufRead>(
        regions_reader: RR,
        config: Config,
        limits: &Limits,
    ) -> Result<Self, Error> {
        let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
        let mut engine = IntersectEngine::from_regions(regions_reader, bed_limits, config)?;
        // Fused record stage does not emit intermediate VCF bytes.
        engine.header_written = true;
        Ok(Self {
            engine,
            vcf_records_read: 0,
        })
    }

    /// Evaluate exact interval overlap and `Mode` (`keep` / `exclude`) for one VCF record.
    pub fn keep(&mut self, vcf_rec: &VcfRecord, raw_line: &[u8]) -> Result<bool, Error> {
        self.vcf_records_read += 1;
        let v_start = vcf_rec.pos - 1;
        let default_end = v_start
            .checked_add(vcf_rec.ref_allele.len() as u64)
            .ok_or(Error::Overflow)?;

        let mut sink = io::sink();
        let empty_hdr: &[Vec<u8>] = &[];
        let overlaps = if !self.engine.config.use_sv_end {
            self.engine.check_interval_overlap(
                empty_hdr,
                &vcf_rec.chrom,
                v_start,
                default_end,
                &mut sink,
            )?
        } else {
            let info = extract_info_field(raw_line).unwrap_or(".");
            let mut any_symbolic = false;
            let mut bnd_mates: Vec<(&str, u64)> = Vec::new();
            if vcf_rec.alt_raw != "." {
                for alt in vcf_rec.alt_raw.split(',') {
                    if is_symbolic_allele(alt) {
                        any_symbolic = true;
                    } else if let Some(mate) = parse_bnd_mate(alt) {
                        bnd_mates.push(mate);
                    }
                }
            }

            let local_end = if any_symbolic || (has_info_svtype(info) && bnd_mates.is_empty()) {
                match parse_info_end(info) {
                    Some(end_pos) if end_pos >= vcf_rec.pos => end_pos,
                    _ => default_end,
                }
            } else {
                default_end
            };

            let mut hit = self.engine.check_interval_overlap(
                empty_hdr,
                &vcf_rec.chrom,
                v_start,
                local_end,
                &mut sink,
            )?;
            for (mate_chrom, mate_pos) in bnd_mates {
                let mate_hit = self.engine.check_interval_overlap(
                    empty_hdr,
                    mate_chrom,
                    mate_pos - 1,
                    mate_pos,
                    &mut sink,
                )?;
                hit = hit || mate_hit;
            }
            hit
        };

        let keep = match self.engine.config.mode {
            Mode::Keep => overlaps,
            Mode::Exclude => !overlaps,
        };
        if keep {
            self.engine.vcf_records_kept += 1;
        } else {
            self.engine.vcf_records_dropped += 1;
        }
        Ok(keep)
    }

    /// Finalize deferred `chromMismatchPolicy` validation after stream EOF.
    pub fn finish(self) -> Result<(), Error> {
        if self.engine.check_mismatch && self.vcf_records_read > 0 && !self.engine.shared_exact {
            if let Some((vcf_chrom, bed_chrom)) = self.engine.min_mismatch {
                return Err(Error::ChromNamingMismatch {
                    vcf_chrom,
                    bed_chrom,
                });
            }
        }
        Ok(())
    }

    /// Thread-safe (`&self`) interval overlap query for chunk-parallel fused VCF workers.
    ///
    /// Updates caller-owned [`VcfBedIntersectWorkerState`] with zero copying of the BED index.
    pub fn keep_shared(
        &self,
        state: &mut VcfBedIntersectWorkerState,
        vcf_rec: &VcfRecord,
        raw_line: &[u8],
    ) -> Result<bool, Error> {
        state.vcf_records_read += 1;
        let v_start = vcf_rec.pos - 1;
        let default_end = v_start
            .checked_add(vcf_rec.ref_allele.len() as u64)
            .ok_or(Error::Overflow)?;

        let check_one =
            |state: &mut VcfBedIntersectWorkerState, chrom: &str, start: u64, end: u64| -> bool {
                match self.engine.bed_by_chrom.get(chrom) {
                    Some(union) => {
                        let hit = overlaps_union(union, start, end);
                        if self.engine.check_mismatch && !state.shared_exact {
                            state.shared_exact = true;
                            state.min_mismatch = None;
                        }
                        hit
                    }
                    None => {
                        if self.engine.check_mismatch && !state.shared_exact {
                            let norm = normalize_chrom(chrom);
                            if let Some(bed_chrom) = self.engine.bed_norm_to_min_chrom.get(&norm) {
                                update_min_mismatch(&mut state.min_mismatch, chrom, bed_chrom);
                            }
                        }
                        false
                    }
                }
            };

        let overlaps = if !self.engine.config.use_sv_end {
            check_one(state, &vcf_rec.chrom, v_start, default_end)
        } else {
            let info = extract_info_field(raw_line).unwrap_or(".");
            let mut any_symbolic = false;
            let mut bnd_mates: Vec<(&str, u64)> = Vec::new();
            if vcf_rec.alt_raw != "." {
                for alt in vcf_rec.alt_raw.split(',') {
                    if is_symbolic_allele(alt) {
                        any_symbolic = true;
                    } else if let Some(mate) = parse_bnd_mate(alt) {
                        bnd_mates.push(mate);
                    }
                }
            }

            let local_end = if any_symbolic || (has_info_svtype(info) && bnd_mates.is_empty()) {
                match parse_info_end(info) {
                    Some(end_pos) if end_pos >= vcf_rec.pos => end_pos,
                    _ => default_end,
                }
            } else {
                default_end
            };

            let mut hit = check_one(state, &vcf_rec.chrom, v_start, local_end);
            for (mate_chrom, mate_pos) in bnd_mates {
                let mate_hit = check_one(state, mate_chrom, mate_pos - 1, mate_pos);
                hit = hit || mate_hit;
            }
            hit
        };

        Ok(match self.engine.config.mode {
            Mode::Keep => overlaps,
            Mode::Exclude => !overlaps,
        })
    }

    /// Merge a worker's [`VcfBedIntersectWorkerState`] associatively into `self`.
    pub fn merge_worker_state(&mut self, state: VcfBedIntersectWorkerState) {
        self.vcf_records_read += state.vcf_records_read;
        if state.shared_exact {
            self.engine.shared_exact = true;
            self.engine.min_mismatch = None;
        } else if !self.engine.shared_exact {
            if let Some((vc, bc)) = state.min_mismatch {
                update_min_mismatch(&mut self.engine.min_mismatch, &vc, &bc);
            }
        }
    }
}

/// Per-worker mismatch/record-count state for parallel [`VcfBedIntersectRecordStage::keep_shared`].
#[derive(Debug, Default)]
pub struct VcfBedIntersectWorkerState {
    vcf_records_read: u64,
    shared_exact: bool,
    min_mismatch: Option<(String, String)>,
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

    let mut engine = IntersectEngine::from_regions(regions_reader, bed_limits, *config)?;

    let mut vcf_reader =
        VcfReader::with_limits(variants_reader, vcf_limits).map_err(Error::VcfIo)?;
    let mut vcf_rec = VcfRecord::default();

    engine.on_header_ready(&vcf_reader.header().header_lines, &mut writer)?;

    while vcf_reader.read_record(&mut vcf_rec).map_err(Error::VcfIo)? {
        engine.observe_record(
            &vcf_reader.header().header_lines,
            &vcf_rec,
            vcf_reader.last_line(),
            &mut writer,
        )?;
    }

    let vcf_records_read = vcf_reader.records_read();
    let report = engine.finalize(
        &vcf_reader.header().header_lines,
        vcf_records_read,
        &mut writer,
    )?;
    writer.flush().map_err(Error::Io)?;
    Ok(report)
}

const VCF_MAGIC_LEN: usize = 6;

fn vcf_looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

fn is_valid_fileformat_line(trimmed: &[u8]) -> bool {
    trimmed.strip_prefix(b"##fileformat=").is_some_and(|fmt| {
        fmt.starts_with(b"VCFv")
            && fmt.len() > b"VCFv".len()
            && fmt.iter().all(|&b| (0x21..=0x7E).contains(&b))
    })
}

struct SharedLineFeed {
    inbox: Arc<Mutex<Vec<u8>>>,
    local: Vec<u8>,
    pos: usize,
}

impl SharedLineFeed {
    fn new(inbox: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            inbox,
            local: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for SharedLineFeed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for SharedLineFeed {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.local.len() {
            self.local.clear();
            self.pos = 0;
            let mut inbox = self
                .inbox
                .lock()
                .expect("vcf-bed-intersect line feed poisoned");
            std::mem::swap(&mut self.local, &mut *inbox);
        }
        Ok(&self.local[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
    }
}

struct VcfStreamBody {
    inbox: Arc<Mutex<Vec<u8>>>,
    reader: VcfReader<SharedLineFeed>,
    record: VcfRecord,
    pending_line: Vec<u8>,
}

enum VcfIntersectPhase {
    ReceivingRegions {
        config: Config,
        limits: Limits,
        decoder: Box<PushBedDecoder>,
        bed_by_chrom: HashMap<String, Vec<(u64, u64)>>,
        bed_records: u64,
    },
    VariantsHeader {
        engine: Box<IntersectEngine>,
        vcf_limits: VcfIoLimits,
        prefix: [u8; VCF_MAGIC_LEN],
        prefix_len: usize,
        magic_checked: bool,
        seen_fileformat: bool,
        header_lines: usize,
        header_bytes: usize,
        header_buf: Vec<u8>,
        pending_line: Vec<u8>,
    },
    VariantsBody {
        engine: Box<IntersectEngine>,
        vcf_limits: VcfIoLimits,
        body: Box<VcfStreamBody>,
    },
    Finished(IntersectReport),
    Poisoned,
}

/// Push-based incremental `moonwater.vcf-bed-intersect` session (`moonwater-stream-v1`).
///
/// Ingests port `regions` (plain-text BED3+) incrementally via [`PushBedDecoder`],
/// indexes merged BED intervals per chromosome on [`Self::end_regions`], then streams
/// port `variants` (plain-text VCF 4.x) line-by-line during [`Self::push_variants`],
/// emitting the validated header and matching records incrementally while preserving
/// the 0-byte fail-closed `chromMismatchPolicy` guardrail.
pub struct VcfBedIntersectStream {
    phase: VcfIntersectPhase,
}

impl VcfBedIntersectStream {
    /// Construct a push-streaming intersect session.
    pub fn new(config: Config, limits: Limits) -> Self {
        let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
        let decoder = Box::new(PushBedDecoder::with_limits(bed_limits));
        Self {
            phase: VcfIntersectPhase::ReceivingRegions {
                config,
                limits,
                decoder,
                bed_by_chrom: HashMap::new(),
                bed_records: 0,
            },
        }
    }

    /// Push a chunk of plain-text BED3+ bytes to port `regions`.
    pub fn push_regions(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let res = match &mut self.phase {
            VcfIntersectPhase::ReceivingRegions {
                decoder,
                bed_by_chrom,
                bed_records,
                ..
            } => decoder
                .push(chunk, &mut |bed_rec, _raw, _line, _idx| {
                    if let Some(ivs) = bed_by_chrom.get_mut(bed_rec.chrom.as_str()) {
                        ivs.push((bed_rec.start, bed_rec.end));
                    } else {
                        bed_by_chrom
                            .insert(bed_rec.chrom.clone(), vec![(bed_rec.start, bed_rec.end)]);
                    }
                    *bed_records += 1;
                    Ok::<(), Error>(())
                })
                .map_err(|e| match e {
                    PushBedError::Decode(be) => Error::BedIo(be),
                    PushBedError::Callback(ce) => ce,
                }),
            VcfIntersectPhase::Poisoned => {
                return Err(Error::InvalidConfig(
                    "vcf-bed-intersect stream has already failed".to_string(),
                ));
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "cannot push port `regions` after regions EOF".to_string(),
                ));
            }
        };
        if res.is_err() {
            self.phase = VcfIntersectPhase::Poisoned;
        }
        res
    }

    /// Signal EOF on port `regions`, index merged BED intervals per chromosome,
    /// and prepare to stream port `variants`.
    pub fn end_regions(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfIntersectPhase::Poisoned);
        match phase {
            VcfIntersectPhase::ReceivingRegions {
                config,
                limits,
                mut decoder,
                mut bed_by_chrom,
                mut bed_records,
            } => {
                decoder
                    .finish(&mut |bed_rec, _raw, _line, _idx| {
                        if let Some(ivs) = bed_by_chrom.get_mut(bed_rec.chrom.as_str()) {
                            ivs.push((bed_rec.start, bed_rec.end));
                        } else {
                            bed_by_chrom
                                .insert(bed_rec.chrom.clone(), vec![(bed_rec.start, bed_rec.end)]);
                        }
                        bed_records += 1;
                        Ok::<(), Error>(())
                    })
                    .map_err(|e| match e {
                        PushBedError::Decode(be) => Error::BedIo(be),
                        PushBedError::Callback(ce) => ce,
                    })?;
                for ivs in bed_by_chrom.values_mut() {
                    ivs.sort_unstable();
                    merge_sorted_in_place(ivs);
                }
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
                let engine = IntersectEngine {
                    config,
                    bed_records,
                    bed_by_chrom,
                    check_mismatch,
                    bed_norm_to_min_chrom,
                    header_written: false,
                    shared_exact: false,
                    min_mismatch: None,
                    buffered_excluded: Vec::new(),
                    vcf_records_kept: 0,
                    vcf_records_dropped: 0,
                };
                let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
                self.phase = VcfIntersectPhase::VariantsHeader {
                    engine: Box::new(engine),
                    vcf_limits,
                    prefix: [0u8; VCF_MAGIC_LEN],
                    prefix_len: 0,
                    magic_checked: false,
                    seen_fileformat: false,
                    header_lines: 0,
                    header_bytes: 0,
                    header_buf: Vec::new(),
                    pending_line: Vec::new(),
                };
                Ok(())
            }
            VcfIntersectPhase::Poisoned => Err(Error::InvalidConfig(
                "vcf-bed-intersect stream has already failed".to_string(),
            )),
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `regions` has already reached EOF".to_string(),
                ))
            }
        }
    }

    fn drain_body_lines(
        body: &mut VcfStreamBody,
        engine: &mut IntersectEngine,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        while body
            .reader
            .read_record(&mut body.record)
            .map_err(Error::VcfIo)?
        {
            engine.observe_record(
                &body.reader.header().header_lines,
                &body.record,
                body.reader.last_line(),
                out,
            )?;
        }
        Ok(())
    }

    /// Push a chunk of plain-text VCF 4.x bytes to port `variants`, appending any
    /// newly emitted header or matching variant rows directly to `out`.
    pub fn push_variants(&mut self, mut chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfIntersectPhase::Poisoned);
        match Self::push_variants_phase(phase, &mut chunk, out) {
            Ok(next_phase) => {
                self.phase = next_phase;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn push_variants_phase(
        mut phase: VcfIntersectPhase,
        chunk: &mut &[u8],
        out: &mut Vec<u8>,
    ) -> Result<VcfIntersectPhase, Error> {
        while !chunk.is_empty() {
            match phase {
                VcfIntersectPhase::VariantsHeader {
                    mut engine,
                    vcf_limits,
                    mut prefix,
                    mut prefix_len,
                    mut magic_checked,
                    mut seen_fileformat,
                    mut header_lines,
                    mut header_bytes,
                    mut header_buf,
                    mut pending_line,
                } => {
                    let max_line = vcf_limits.max_line_bytes;
                    let mut feed_prefix: Option<[u8; VCF_MAGIC_LEN]> = None;
                    if !magic_checked {
                        let need = VCF_MAGIC_LEN - prefix_len;
                        let take = chunk.len().min(need);
                        prefix[prefix_len..prefix_len + take].copy_from_slice(&chunk[..take]);
                        prefix_len += take;
                        *chunk = &chunk[take..];
                        if prefix_len < VCF_MAGIC_LEN {
                            return Ok(VcfIntersectPhase::VariantsHeader {
                                engine,
                                vcf_limits,
                                prefix,
                                prefix_len,
                                magic_checked,
                                seen_fileformat,
                                header_lines,
                                header_bytes,
                                header_buf,
                                pending_line,
                            });
                        }
                        if vcf_looks_compressed(&prefix) {
                            let err = VcfReader::with_limits(&prefix[..], vcf_limits)
                                .err()
                                .expect("compressed magic must fail VcfReader");
                            return Err(Error::VcfIo(err));
                        }
                        magic_checked = true;
                        feed_prefix = Some(prefix);
                    }

                    let process_slice = |mut slice: &[u8],
                                         header_buf: &mut Vec<u8>,
                                         pending_line: &mut Vec<u8>,
                                         seen_fileformat: &mut bool,
                                         header_lines: &mut usize,
                                         header_bytes: &mut usize,
                                         engine: &mut IntersectEngine,
                                         out: &mut Vec<u8>|
                     -> Result<(usize, Option<Box<VcfStreamBody>>), Error> {
                        let orig_len = slice.len();
                        while !slice.is_empty() {
                            match slice.iter().position(|&b| b == b'\n') {
                                None => {
                                    let exceed = pending_line
                                        .len()
                                        .checked_add(slice.len())
                                        .is_none_or(|n| {
                                            !(n <= max_line
                                                || (max_line < usize::MAX
                                                    && n == max_line + 1
                                                    && slice.last() == Some(&b'\r')))
                                        });
                                    if exceed {
                                        let take = max_line
                                            .saturating_sub(pending_line.len())
                                            .saturating_add(2)
                                            .min(slice.len());
                                        header_buf.extend_from_slice(pending_line);
                                        header_buf.extend_from_slice(&slice[..take]);
                                        let err =
                                            VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                .err()
                                                .expect("oversized header line must fail VcfReader");
                                        return Err(Error::VcfIo(err));
                                    }
                                    pending_line.extend_from_slice(slice);
                                    return Ok((orig_len, None));
                                }
                                Some(nl) => {
                                    let trailing_cr = (nl > 0 && slice[nl - 1] == b'\r')
                                        || (nl == 0 && pending_line.last() == Some(&b'\r'));
                                    if pending_line
                                        .len()
                                        .checked_add(nl)
                                        .map(|n| n - usize::from(trailing_cr))
                                        .is_none_or(|n| n > max_line)
                                    {
                                        let take = max_line
                                            .saturating_sub(pending_line.len())
                                            .saturating_add(2)
                                            .min(nl);
                                        header_buf.extend_from_slice(pending_line);
                                        header_buf.extend_from_slice(&slice[..take]);
                                        let err =
                                            VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                .err()
                                                .expect("oversized header line must fail VcfReader");
                                        return Err(Error::VcfIo(err));
                                    }
                                    pending_line.extend_from_slice(&slice[..nl]);
                                    slice = &slice[nl + 1..];

                                    header_buf.extend_from_slice(pending_line);
                                    header_buf.push(b'\n');

                                    let trimmed = pending_line
                                        .strip_suffix(b"\r")
                                        .unwrap_or(pending_line.as_slice());

                                    if !*seen_fileformat {
                                        if trimmed.is_empty() {
                                            pending_line.clear();
                                            continue;
                                        }
                                        if !is_valid_fileformat_line(trimmed) {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                vcf_limits,
                                            )
                                            .err()
                                            .expect("invalid fileformat must fail VcfReader");
                                            return Err(Error::VcfIo(err));
                                        }
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > vcf_limits.max_header_bytes)
                                        {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                vcf_limits,
                                            )
                                            .err()
                                            .expect("oversized header must fail VcfReader");
                                            return Err(Error::VcfIo(err));
                                        }
                                        *seen_fileformat = true;
                                        pending_line.clear();
                                        continue;
                                    }

                                    if trimmed.is_empty() {
                                        let err =
                                            VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                .err()
                                                .expect("empty line in header must fail VcfReader");
                                        return Err(Error::VcfIo(err));
                                    }
                                    if trimmed.starts_with(b"##") {
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > vcf_limits.max_header_bytes)
                                        {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                vcf_limits,
                                            )
                                            .err()
                                            .expect("oversized header must fail VcfReader");
                                            return Err(Error::VcfIo(err));
                                        }
                                        pending_line.clear();
                                        continue;
                                    }
                                    if trimmed.starts_with(b"#") {
                                        pending_line.clear();
                                        let inbox =
                                            Arc::new(Mutex::new(std::mem::take(header_buf)));
                                        let feed = SharedLineFeed::new(Arc::clone(&inbox));
                                        let reader = VcfReader::with_limits(feed, vcf_limits)
                                            .map_err(Error::VcfIo)?;
                                        engine.on_header_ready(
                                            &reader.header().header_lines,
                                            out,
                                        )?;
                                        return Ok((
                                            orig_len - slice.len(),
                                            Some(Box::new(VcfStreamBody {
                                                inbox,
                                                reader,
                                                record: VcfRecord::default(),
                                                pending_line: Vec::new(),
                                            })),
                                        ));
                                    }

                                    let err = VcfReader::with_limits(&header_buf[..], vcf_limits)
                                        .err()
                                        .expect("missing #CHROM header must fail VcfReader");
                                    return Err(Error::VcfIo(err));
                                }
                            }
                        }
                        Ok((orig_len, None))
                    };

                    if let Some(pref) = feed_prefix {
                        let (consumed, transition) = process_slice(
                            &pref[..],
                            &mut header_buf,
                            &mut pending_line,
                            &mut seen_fileformat,
                            &mut header_lines,
                            &mut header_bytes,
                            &mut engine,
                            out,
                        )?;
                        if let Some(body) = transition {
                            phase = VcfIntersectPhase::VariantsBody {
                                engine,
                                vcf_limits,
                                body,
                            };
                            let leftover = &pref[consumed..];
                            if !leftover.is_empty() {
                                let mut leftover_slice = leftover;
                                phase = Self::push_variants_phase(phase, &mut leftover_slice, out)?;
                            }
                            continue;
                        }
                    }

                    if !chunk.is_empty() {
                        let (consumed, transition) = process_slice(
                            chunk,
                            &mut header_buf,
                            &mut pending_line,
                            &mut seen_fileformat,
                            &mut header_lines,
                            &mut header_bytes,
                            &mut engine,
                            out,
                        )?;
                        *chunk = &chunk[consumed..];
                        if let Some(body) = transition {
                            phase = VcfIntersectPhase::VariantsBody {
                                engine,
                                vcf_limits,
                                body,
                            };
                            continue;
                        }
                    }

                    phase = VcfIntersectPhase::VariantsHeader {
                        engine,
                        vcf_limits,
                        prefix,
                        prefix_len,
                        magic_checked,
                        seen_fileformat,
                        header_lines,
                        header_bytes,
                        header_buf,
                        pending_line,
                    };
                }

                VcfIntersectPhase::VariantsBody {
                    mut engine,
                    vcf_limits,
                    mut body,
                } => {
                    let max_line = vcf_limits.max_line_bytes;
                    let bytes = *chunk;
                    *chunk = &[];

                    let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
                        {
                            let mut buf = body
                                .inbox
                                .lock()
                                .expect("vcf-bed-intersect line feed poisoned");
                            buf.extend_from_slice(&body.pending_line);
                            buf.extend_from_slice(&bytes[..=last_nl]);
                        }
                        body.pending_line.clear();
                        Self::drain_body_lines(&mut body, &mut engine, out)?;
                        &bytes[last_nl + 1..]
                    } else {
                        bytes
                    };

                    if !tail.is_empty() {
                        let exceed =
                            body.pending_line
                                .len()
                                .checked_add(tail.len())
                                .is_none_or(|n| {
                                    !(n <= max_line
                                        || (max_line < usize::MAX
                                            && n == max_line + 1
                                            && tail.last() == Some(&b'\r')))
                                });
                        if exceed {
                            let take = max_line
                                .saturating_sub(body.pending_line.len())
                                .saturating_add(2)
                                .min(tail.len());
                            {
                                let mut buf = body
                                    .inbox
                                    .lock()
                                    .expect("vcf-bed-intersect line feed poisoned");
                                buf.extend_from_slice(&body.pending_line);
                                buf.extend_from_slice(&tail[..take]);
                            }
                            body.pending_line.clear();
                            Self::drain_body_lines(&mut body, &mut engine, out)?;
                        } else {
                            body.pending_line.extend_from_slice(tail);
                        }
                    }

                    phase = VcfIntersectPhase::VariantsBody {
                        engine,
                        vcf_limits,
                        body,
                    };
                }

                _ => {
                    return Err(Error::InvalidConfig(
                        "port `variants` is not active".to_string(),
                    ));
                }
            }
        }
        Ok(phase)
    }

    /// Signal EOF on port `variants`, validate any trailing line, evaluate the
    /// chrom-mismatch guardrail before flushing any deferred output into `out`,
    /// and record the final [`IntersectReport`].
    pub fn end_variants(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfIntersectPhase::Poisoned);
        match phase {
            VcfIntersectPhase::VariantsHeader {
                engine,
                vcf_limits,
                prefix,
                prefix_len,
                magic_checked,
                mut header_buf,
                pending_line,
                ..
            } => {
                let raw = if !magic_checked {
                    &prefix[..prefix_len]
                } else {
                    header_buf.extend_from_slice(&pending_line);
                    &header_buf[..]
                };
                let reader = VcfReader::with_limits(raw, vcf_limits).map_err(Error::VcfIo)?;
                let report = engine.finalize(&reader.header().header_lines, 0, out)?;
                self.phase = VcfIntersectPhase::Finished(report);
                Ok(())
            }
            VcfIntersectPhase::VariantsBody {
                mut engine,
                mut body,
                ..
            } => {
                if !body.pending_line.is_empty() {
                    {
                        let mut buf = body
                            .inbox
                            .lock()
                            .expect("vcf-bed-intersect line feed poisoned");
                        buf.extend_from_slice(&body.pending_line);
                    }
                    body.pending_line.clear();
                    Self::drain_body_lines(&mut body, &mut engine, out)?;
                }
                let vcf_records_read = body.reader.records_read();
                let report =
                    engine.finalize(&body.reader.header().header_lines, vcf_records_read, out)?;
                self.phase = VcfIntersectPhase::Finished(report);
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "port `variants` is not active".to_string(),
            )),
        }
    }

    /// Return the final [`IntersectReport`] after both `regions` and `variants` reached EOF.
    pub fn finish(self) -> Result<IntersectReport, Error> {
        match self.phase {
            VcfIntersectPhase::Finished(report) => Ok(report),
            _ => Err(Error::InvalidConfig(
                "cannot finish vcf-bed-intersect stream before both `regions` and `variants` reach EOF"
                    .to_string(),
            )),
        }
    }
}

/// Parse scientific configuration JSON for `moonwater.vcf-bed-intersect` v1.0.0.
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
    let mut use_sv_end: Option<bool> = None;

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
                "useSvEnd" => {
                    if use_sv_end.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `useSvEnd`".to_string()));
                    }
                    use_sv_end = Some(p.parse_bool("useSvEnd")?);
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
    Ok(Config::new(mode, chrom_mismatch_policy).with_use_sv_end(use_sv_end.unwrap_or(false)))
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

    fn parse_bool(&mut self, key: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "key `{key}` must be a JSON boolean"
            )))
        }
    }
}
