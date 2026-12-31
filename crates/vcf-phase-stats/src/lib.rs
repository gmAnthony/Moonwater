//! Moonwater Microtool: `moonwater.vcf-phase-stats`
//! Version: `0.1.0`
//! Contract: `specs/tools/vcf-phase-stats-v1.md` (ADR-0036)
//! License: `MIT OR Apache-2.0`
//! Classification: Zero-dependency scientific core (`moonwater-vcfio` only,
//! `#![forbid(unsafe_code)]`, 0 external crates, 0 WASM host imports).
//! Data-flow: `O(blocks)-bounded-state`; inputs `variants` (stream-probe); emission `summary-at-finish`
//! (pipelineBreaker: `false`, volume: `fixed-summary`, compute: `light`).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Scientific validation: `not-provided`.
//!
//! ```
//! use moonwater_vcf_phase_stats::{compute_phase_stats_bytes, Config, Limits};
//!
//! let vcf = concat!(
//!     "##fileformat=VCFv4.2\n",
//!     "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n",
//!     "##FORMAT=<ID=PS,Number=1,Type=Integer,Description=\"Phase set\">\n",
//!     "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
//!     "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:100\n",
//!     "chr1\t1100\t.\tC\tT\t50\tPASS\t.\tGT:PS\t1|0:100\n",
//! ).as_bytes();
//! let summary = compute_phase_stats_bytes(vcf, &Config::default(), &Limits::default()).unwrap();
//! assert_eq!(summary.total_het_sites, 2);
//! assert_eq!(summary.phased_het_sites, 2);
//! assert_eq!(summary.n50_bp, 1000);
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, Read};

pub use moonwater_vcfio::Limits;
use moonwater_vcfio::{ErrorKind as VcfErrorKind, PushVcfDecoder, PushVcfError, VcfHeader};

/// Explicit scientific configuration for `moonwater.vcf-phase-stats` v0.1.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Target sample column name (`None` = auto-select sole sample in single-sample VCF;
    /// fails closed with `ambiguous_sample` on multi-sample VCFs per ADR-0036 §4 Decision #3).
    pub sample: Option<String>,
    /// When `true` (default), count only records with `FILTER == "PASS"` or `"."`.
    pub pass_only: bool,
    /// When `true`, restrict phasing evaluation to single-nucleotide variants (`len(REF) == 1`
    /// and every ALT allele has `len == 1` and is not `*` or `.`).
    pub snp_only: bool,
    /// Optional reference genome length in bp (`>= 1`) for exact `ng50Bp` computation.
    pub genome_length_bp: Option<u64>,
    /// When `true`, assign `|`-phased het sites lacking `FORMAT/PS` to an implicit per-chromosome
    /// phase block (default `false` per ADR-0036 §4 Decision #4).
    pub allow_implicit_chrom_block: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sample: None,
            pass_only: true,
            snp_only: false,
            genome_length_bp: None,
            allow_implicit_chrom_block: false,
        }
    }
}

impl Config {
    /// Validate all configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if let Some(ref s) = self.sample {
            if s.is_empty() {
                return Err(Error::InvalidConfig(
                    "`sample` must be a non-empty string or null".to_string(),
                ));
            }
        }
        if let Some(g) = self.genome_length_bp {
            if g == 0 {
                return Err(Error::InvalidConfig(
                    "`genomeLengthBp` must be >= 1 when specified".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Structured PHI-safe error returned by `moonwater.vcf-phase-stats`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    MissingSample,
    AmbiguousSample { sample_count: usize },
    UnknownSample,
    InvalidPsValue { line: u64, record: u64 },
    InvalidUtf8 { line: u64, record: u64 },
    VcfIo(moonwater_vcfio::Error),
    Io(io::Error),
}

impl Error {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::MissingSample => "missing_sample",
            Self::AmbiguousSample { .. } => "ambiguous_sample",
            Self::UnknownSample => "unknown_sample",
            Self::InvalidPsValue { .. } => "invalid_ps_value",
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::VcfIo(e) => match e.kind() {
                VcfErrorKind::CompressedInput => "compressed_input",
                VcfErrorKind::EmptyInput => "empty_input",
                VcfErrorKind::MissingFileFormat
                | VcfErrorKind::MissingHeader
                | VcfErrorKind::InvalidHeader => "invalid_header",
                VcfErrorKind::LineTooLong { .. } => "line_too_long",
                VcfErrorKind::TooManyRecords { .. } => "too_many_records",
                VcfErrorKind::HeaderTooLarge { .. } => "header_too_large",
                VcfErrorKind::Io => "io_error",
                _ => "invalid_record",
            },
            Self::Io(_) => "io_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Io(_) => 1,
            Self::InvalidConfig(_) | Self::AmbiguousSample { .. } => 3,
            Self::MissingSample
            | Self::UnknownSample
            | Self::InvalidPsValue { .. }
            | Self::InvalidUtf8 { .. } => 2,
            Self::VcfIo(e) => match e.kind() {
                VcfErrorKind::Io => 1,
                VcfErrorKind::LineTooLong { .. }
                | VcfErrorKind::TooManyRecords { .. }
                | VcfErrorKind::HeaderTooLarge { .. } => 4,
                _ => 2,
            },
        }
    }

    pub fn is_config(&self) -> bool {
        matches!(self, Self::InvalidConfig(_) | Self::AmbiguousSample { .. })
    }

    pub fn is_limit(&self) -> bool {
        matches!(self, Self::VcfIo(e) if e.is_limit())
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Self::InvalidPsValue { line, .. } | Self::InvalidUtf8 { line, .. } => Some(*line),
            Self::VcfIo(e) => e.line(),
            _ => None,
        }
    }

    pub fn record(&self) -> Option<u64> {
        match self {
            Self::InvalidPsValue { record, .. } | Self::InvalidUtf8 { record, .. } => Some(*record),
            Self::VcfIo(e) => e.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::MissingSample => {
                write!(f, "VCF header declares 0 sample columns; phasing statistics require at least 1 sample")
            }
            Self::AmbiguousSample { sample_count } => write!(
                f,
                "VCF header declares {sample_count} samples and `sample` was omitted; specify `sample` explicitly"
            ),
            Self::UnknownSample => {
                write!(f, "requested `sample` was not found in VCF #CHROM header")
            }
            Self::InvalidPsValue { line, record } => write!(
                f,
                "line {line} (record {record}): invalid non-integer FORMAT/PS value"
            ),
            Self::InvalidUtf8 { line, record } => write!(
                f,
                "line {line} (record {record}): invalid UTF-8 bytes in VCF data record"
            ),
            Self::VcfIo(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

// ---------------------------------------------------------------------------
// Output summary data model & exact arithmetic
// ---------------------------------------------------------------------------

/// Per-chromosome phase-block summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromPhaseSummary {
    pub chrom: String,
    pub total_het_sites: u64,
    pub phased_het_sites: u64,
    pub unphased_het_sites: u64,
    pub phased_with_ps_sites: u64,
    pub phased_without_ps_sites: u64,
    pub phased_het_fraction: String,
    pub multi_site_blocks: u64,
    pub singleton_blocks: u64,
    pub total_phased_span_bp: u64,
    pub n50_bp: u64,
    pub max_block_span_bp: u64,
    pub max_block_variants: u64,
}

/// Genome-wide + per-chromosome phasing QC summary emitted by `moonwater.vcf-phase-stats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub sample: String,
    pub records_evaluated: u64,
    pub total_het_sites: u64,
    pub phased_het_sites: u64,
    pub unphased_het_sites: u64,
    pub phased_with_ps_sites: u64,
    pub phased_without_ps_sites: u64,
    pub phased_het_fraction: String,
    pub multi_site_blocks: u64,
    pub singleton_blocks: u64,
    pub total_phased_span_bp: u64,
    pub n50_bp: u64,
    pub genome_length_bp: Option<u64>,
    pub ng50_bp: Option<u64>,
    pub max_block_span_bp: u64,
    pub max_block_variants: u64,
    pub chromosomes: Vec<ChromPhaseSummary>,
}

/// Format exact `num / den` to 6 decimal places using round-half-to-even `u128` arithmetic.
pub fn format_ratio_6dp(num: u128, den: u128) -> String {
    if den == 0 {
        return "0.000000".to_string();
    }
    const SCALE: u128 = 1_000_000;
    let scaled_num = num.saturating_mul(SCALE);
    let mut q = scaled_num / den;
    let r = scaled_num % den;
    let twice_r = r.saturating_mul(2);
    if twice_r > den || (twice_r == den && (q & 1) == 1) {
        q += 1;
    }
    let whole = q / SCALE;
    let frac = q % SCALE;
    format!("{whole}.{frac:06}")
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Compute exact N50/NG50 over descending block spans for a given target `half_bp`.
fn compute_nx_from_spans(spans_desc: &[u64], target_bp: u128) -> u64 {
    if target_bp == 0 || spans_desc.is_empty() {
        return 0;
    }
    let mut cum: u128 = 0;
    for &span in spans_desc {
        if span == 0 {
            break;
        }
        cum += u128::from(span);
        if cum >= target_bp {
            return span;
        }
    }
    0
}

impl Summary {
    /// Serialize to exact canonical JSON (strictly alphabetical keys + trailing `\n`).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut s = String::with_capacity(512);
        s.push_str("{\"chromosomes\":[");
        for (i, c) in self.chromosomes.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"chrom\":");
            push_json_str(&mut s, &c.chrom);
            let _ = write!(
                s,
                ",\"maxBlockSpanBp\":{},\"maxBlockVariants\":{},\"multiSiteBlocks\":{},\"n50Bp\":{},\"phasedHetFraction\":\"{}\",\"phasedHetSites\":{},\"phasedWithPsSites\":{},\"phasedWithoutPsSites\":{},\"singletonBlocks\":{},\"totalHetSites\":{},\"totalPhasedSpanBp\":{},\"unphasedHetSites\":{}}}",
                c.max_block_span_bp,
                c.max_block_variants,
                c.multi_site_blocks,
                c.n50_bp,
                c.phased_het_fraction,
                c.phased_het_sites,
                c.phased_with_ps_sites,
                c.phased_without_ps_sites,
                c.singleton_blocks,
                c.total_het_sites,
                c.total_phased_span_bp,
                c.unphased_het_sites
            );
        }
        s.push_str("],\"genomeLengthBp\":");
        match self.genome_length_bp {
            None => s.push_str("null"),
            Some(g) => {
                let _ = write!(s, "{g}");
            }
        }
        let _ = write!(
            s,
            ",\"maxBlockSpanBp\":{},\"maxBlockVariants\":{},\"multiSiteBlocks\":{},\"n50Bp\":{},\"ng50Bp\":",
            self.max_block_span_bp,
            self.max_block_variants,
            self.multi_site_blocks,
            self.n50_bp
        );
        match self.ng50_bp {
            None => s.push_str("null"),
            Some(v) => {
                let _ = write!(s, "{v}");
            }
        }
        let _ = write!(
            s,
            ",\"phasedHetFraction\":\"{}\",\"phasedHetSites\":{},\"phasedWithPsSites\":{},\"phasedWithoutPsSites\":{},\"recordsEvaluated\":{},\"sample\":",
            self.phased_het_fraction,
            self.phased_het_sites,
            self.phased_with_ps_sites,
            self.phased_without_ps_sites,
            self.records_evaluated
        );
        push_json_str(&mut s, &self.sample);
        let _ = write!(
            s,
            ",\"singletonBlocks\":{},\"totalHetSites\":{},\"totalPhasedSpanBp\":{},\"unphasedHetSites\":{}}}",
            self.singleton_blocks,
            self.total_het_sites,
            self.total_phased_span_bp,
            self.unphased_het_sites
        );
        s.into_bytes()
    }

    /// Serialize to exact canonical JSON with a trailing `\n` for CLI stdout.
    pub fn to_canonical_json_line(&self) -> Vec<u8> {
        let mut out = self.to_canonical_json();
        out.push(b'\n');
        out
    }
}

// ---------------------------------------------------------------------------
// Core GT / PS parsing and streaming accumulator
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PsKey {
    Explicit(u64),
    ImplicitChrom,
}

#[derive(Debug, Clone, Copy)]
struct BlockAcc {
    min_pos: u64,
    max_pos: u64,
    variant_count: u64,
}

impl BlockAcc {
    fn new(pos: u64) -> Self {
        Self {
            min_pos: pos,
            max_pos: pos,
            variant_count: 1,
        }
    }

    fn update(&mut self, pos: u64) {
        if pos < self.min_pos {
            self.min_pos = pos;
        }
        if pos > self.max_pos {
            self.max_pos = pos;
        }
        self.variant_count += 1;
    }

    fn span_bp(&self) -> u64 {
        if self.variant_count >= 2 {
            self.max_pos.saturating_sub(self.min_pos)
        } else {
            0
        }
    }
}

#[derive(Default)]
struct ChromAcc {
    chrom: String,
    total_het_sites: u64,
    phased_het_sites: u64,
    unphased_het_sites: u64,
    phased_with_ps_sites: u64,
    phased_without_ps_sites: u64,
    blocks: BTreeMap<PsKey, BlockAcc>,
}

enum HetStatus {
    Other,
    Unphased,
    Phased,
}

fn parse_ascii_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

fn parse_ascii_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn classify_diploid_gt(gt: &str) -> HetStatus {
    if gt.is_empty() || gt == "." {
        return HetStatus::Other;
    }
    let bytes = gt.as_bytes();
    let mut sep_pos: Option<usize> = None;
    let mut sep_byte: u8 = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'|' || b == b'/' {
            if sep_pos.is_some() {
                // Triploid or higher: not diploid.
                return HetStatus::Other;
            }
            sep_pos = Some(i);
            sep_byte = b;
        }
    }
    let Some(idx) = sep_pos else {
        return HetStatus::Other;
    };
    let left = &gt[..idx];
    let right = &gt[idx + 1..];
    let (Some(a), Some(b)) = (parse_ascii_u32(left), parse_ascii_u32(right)) else {
        return HetStatus::Other;
    };
    if a == b {
        return HetStatus::Other;
    }
    if sep_byte == b'|' {
        HetStatus::Phased
    } else {
        HetStatus::Unphased
    }
}

fn is_pass_filter(filter: &str) -> bool {
    filter == "PASS" || filter == "."
}

fn is_snp_record(ref_allele: &str, alt_field: &str) -> bool {
    if ref_allele.len() != 1 || alt_field.is_empty() || alt_field == "." {
        return false;
    }
    alt_field
        .split(',')
        .all(|a| a.len() == 1 && a != "*" && a != ".")
}

fn resolve_sample(header: &VcfHeader, config: &Config) -> Result<(usize, String), Error> {
    let samples = &header.samples;
    if samples.is_empty() {
        return Err(Error::MissingSample);
    }
    match &config.sample {
        None => {
            if samples.len() == 1 {
                Ok((0, samples[0].clone()))
            } else {
                Err(Error::AmbiguousSample {
                    sample_count: samples.len(),
                })
            }
        }
        Some(target) => samples
            .iter()
            .position(|s| s == target)
            .map(|idx| (idx, target.clone()))
            .ok_or(Error::UnknownSample),
    }
}

struct PhaseState {
    sample_idx: usize,
    sample_name: String,
    records_evaluated: u64,
    chrom_order: Vec<String>,
    chrom_index: HashMap<String, usize>,
    chrom_accs: Vec<ChromAcc>,
}

impl PhaseState {
    fn new(sample_idx: usize, sample_name: String) -> Self {
        Self {
            sample_idx,
            sample_name,
            records_evaluated: 0,
            chrom_order: Vec::new(),
            chrom_index: HashMap::new(),
            chrom_accs: Vec::new(),
        }
    }

    fn process_record(
        &mut self,
        config: &Config,
        raw_line: &[u8],
        line_no: u64,
        rec_idx: u64,
    ) -> Result<(), Error> {
        let line = std::str::from_utf8(raw_line).map_err(|_| Error::InvalidUtf8 {
            line: line_no,
            record: rec_idx,
        })?;
        let mut iter = line.split('\t');
        let chrom = iter.next().unwrap_or("");
        let pos_str = iter.next().unwrap_or("");
        let _id = iter.next().unwrap_or("");
        let ref_allele = iter.next().unwrap_or("");
        let alt_field = iter.next().unwrap_or("");
        let _qual = iter.next().unwrap_or("");
        let filter = iter.next().unwrap_or("");
        let _info = iter.next().unwrap_or("");
        let format_field = iter.next().unwrap_or("");

        if config.pass_only && !is_pass_filter(filter) {
            return Ok(());
        }
        if config.snp_only && !is_snp_record(ref_allele, alt_field) {
            return Ok(());
        }

        self.records_evaluated += 1;

        let Some(sample_col) = iter.nth(self.sample_idx) else {
            return Ok(());
        };
        if format_field.is_empty() || sample_col.is_empty() || sample_col == "." {
            return Ok(());
        }

        let mut gt_idx: Option<usize> = None;
        let mut ps_idx: Option<usize> = None;
        for (i, key) in format_field.split(':').enumerate() {
            if key == "GT" && gt_idx.is_none() {
                gt_idx = Some(i);
            } else if key == "PS" && ps_idx.is_none() {
                ps_idx = Some(i);
            }
        }
        let Some(gt_i) = gt_idx else {
            return Ok(());
        };

        let mut gt_val: Option<&str> = None;
        let mut ps_val: Option<&str> = None;
        for (i, val) in sample_col.split(':').enumerate() {
            if i == gt_i {
                gt_val = Some(val);
            }
            if ps_idx == Some(i) {
                ps_val = Some(val);
            }
        }

        let status = match gt_val {
            Some(g) => classify_diploid_gt(g),
            None => HetStatus::Other,
        };
        if matches!(status, HetStatus::Other) {
            return Ok(());
        }

        let pos: u64 = pos_str.parse().unwrap_or(0);
        let c_idx = match self.chrom_index.get(chrom) {
            Some(&idx) => idx,
            None => {
                let idx = self.chrom_accs.len();
                let owned = chrom.to_string();
                self.chrom_order.push(owned.clone());
                self.chrom_index.insert(owned.clone(), idx);
                self.chrom_accs.push(ChromAcc {
                    chrom: owned,
                    ..ChromAcc::default()
                });
                idx
            }
        };

        let acc = &mut self.chrom_accs[c_idx];
        acc.total_het_sites += 1;
        match status {
            HetStatus::Other => unreachable!(),
            HetStatus::Unphased => {
                acc.unphased_het_sites += 1;
            }
            HetStatus::Phased => {
                acc.phased_het_sites += 1;
                let parsed_ps: Option<u64> = match ps_val {
                    None | Some("") | Some(".") => None,
                    Some(raw_ps) => {
                        let v = parse_ascii_u64(raw_ps).ok_or(Error::InvalidPsValue {
                            line: line_no,
                            record: rec_idx,
                        })?;
                        Some(v)
                    }
                };
                match parsed_ps {
                    Some(ps) => {
                        acc.phased_with_ps_sites += 1;
                        acc.blocks
                            .entry(PsKey::Explicit(ps))
                            .and_modify(|b| b.update(pos))
                            .or_insert_with(|| BlockAcc::new(pos));
                    }
                    None => {
                        acc.phased_without_ps_sites += 1;
                        if config.allow_implicit_chrom_block {
                            acc.blocks
                                .entry(PsKey::ImplicitChrom)
                                .and_modify(|b| b.update(pos))
                                .or_insert_with(|| BlockAcc::new(pos));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(self, genome_length_bp: Option<u64>) -> Summary {
        let mut total_het_sites: u64 = 0;
        let mut phased_het_sites: u64 = 0;
        let mut unphased_het_sites: u64 = 0;
        let mut phased_with_ps_sites: u64 = 0;
        let mut phased_without_ps_sites: u64 = 0;
        let mut multi_site_blocks: u64 = 0;
        let mut singleton_blocks: u64 = 0;
        let mut total_phased_span_bp: u64 = 0;
        let mut max_block_span_bp: u64 = 0;
        let mut max_block_variants: u64 = 0;

        let mut all_spans: Vec<u64> = Vec::new();
        let mut chromosomes: Vec<ChromPhaseSummary> = Vec::with_capacity(self.chrom_accs.len());

        for c in self.chrom_accs {
            total_het_sites += c.total_het_sites;
            phased_het_sites += c.phased_het_sites;
            unphased_het_sites += c.unphased_het_sites;
            phased_with_ps_sites += c.phased_with_ps_sites;
            phased_without_ps_sites += c.phased_without_ps_sites;

            let mut c_multi: u64 = 0;
            let mut c_single: u64 = 0;
            let mut c_span_sum: u64 = 0;
            let mut c_max_span: u64 = 0;
            let mut c_max_vars: u64 = 0;
            let mut c_spans: Vec<u64> = Vec::new();

            for b in c.blocks.values() {
                if b.variant_count >= 2 {
                    c_multi += 1;
                    let span = b.span_bp();
                    c_span_sum = c_span_sum.saturating_add(span);
                    if span > c_max_span {
                        c_max_span = span;
                    }
                    if b.variant_count > c_max_vars {
                        c_max_vars = b.variant_count;
                    }
                    if span > 0 {
                        c_spans.push(span);
                        all_spans.push(span);
                    }
                } else {
                    c_single += 1;
                    if b.variant_count > c_max_vars {
                        c_max_vars = b.variant_count;
                    }
                }
            }

            c_spans.sort_unstable_by(|a, b| b.cmp(a));
            let c_n50 = compute_nx_from_spans(&c_spans, u128::from(c_span_sum).div_ceil(2));

            multi_site_blocks += c_multi;
            singleton_blocks += c_single;
            total_phased_span_bp = total_phased_span_bp.saturating_add(c_span_sum);
            if c_max_span > max_block_span_bp {
                max_block_span_bp = c_max_span;
            }
            if c_max_vars > max_block_variants {
                max_block_variants = c_max_vars;
            }

            chromosomes.push(ChromPhaseSummary {
                chrom: c.chrom,
                total_het_sites: c.total_het_sites,
                phased_het_sites: c.phased_het_sites,
                unphased_het_sites: c.unphased_het_sites,
                phased_with_ps_sites: c.phased_with_ps_sites,
                phased_without_ps_sites: c.phased_without_ps_sites,
                phased_het_fraction: format_ratio_6dp(
                    u128::from(c.phased_het_sites),
                    u128::from(c.total_het_sites),
                ),
                multi_site_blocks: c_multi,
                singleton_blocks: c_single,
                total_phased_span_bp: c_span_sum,
                n50_bp: c_n50,
                max_block_span_bp: c_max_span,
                max_block_variants: c_max_vars,
            });
        }

        all_spans.sort_unstable_by(|a, b| b.cmp(a));
        let n50_bp =
            compute_nx_from_spans(&all_spans, u128::from(total_phased_span_bp).div_ceil(2));
        let ng50_bp =
            genome_length_bp.map(|g| compute_nx_from_spans(&all_spans, u128::from(g).div_ceil(2)));

        Summary {
            sample: self.sample_name,
            records_evaluated: self.records_evaluated,
            total_het_sites,
            phased_het_sites,
            unphased_het_sites,
            phased_with_ps_sites,
            phased_without_ps_sites,
            phased_het_fraction: format_ratio_6dp(
                u128::from(phased_het_sites),
                u128::from(total_het_sites),
            ),
            multi_site_blocks,
            singleton_blocks,
            total_phased_span_bp,
            n50_bp,
            genome_length_bp,
            ng50_bp,
            max_block_span_bp,
            max_block_variants,
            chromosomes,
        }
    }
}

// ---------------------------------------------------------------------------
// Push-streaming engine (`moonwater-stream-v1`) + Reader convenience APIs
// ---------------------------------------------------------------------------

/// Incremental push-based streaming VCF phase-block statistics reducer.
pub struct VcfPhaseStatsStream {
    config: Config,
    decoder: PushVcfDecoder,
    state: Option<PhaseState>,
}

impl VcfPhaseStatsStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            decoder: PushVcfDecoder::with_limits(limits),
            state: None,
        })
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let config = &self.config;
        let state_slot = &mut self.state;

        self.decoder
            .push(chunk, &mut |hdr, _rec, raw_line, line_no, rec_idx| {
                if state_slot.is_none() {
                    let (idx, name) = resolve_sample(hdr, config)?;
                    *state_slot = Some(PhaseState::new(idx, name));
                }
                state_slot
                    .as_mut()
                    .unwrap()
                    .process_record(config, raw_line, line_no, rec_idx)
            })
            .map_err(|e| match e {
                PushVcfError::Decode(ve) => Error::VcfIo(ve),
                PushVcfError::Callback(ce) => ce,
            })
    }

    pub fn finish(mut self) -> Result<Summary, Error> {
        let config = &self.config;
        let state_slot = &mut self.state;

        let hdr = self
            .decoder
            .finish(&mut |hdr, _rec, raw_line, line_no, rec_idx| {
                if state_slot.is_none() {
                    let (idx, name) = resolve_sample(hdr, config)?;
                    *state_slot = Some(PhaseState::new(idx, name));
                }
                state_slot
                    .as_mut()
                    .unwrap()
                    .process_record(config, raw_line, line_no, rec_idx)
            })
            .map_err(|e| match e {
                PushVcfError::Decode(ve) => Error::VcfIo(ve),
                PushVcfError::Callback(ce) => ce,
            })?;

        let state = match state_slot.take() {
            Some(s) => s,
            None => {
                let (idx, name) = resolve_sample(&hdr, config)?;
                PhaseState::new(idx, name)
            }
        };
        Ok(state.finish(config.genome_length_bp))
    }
}

/// Compute phasing statistics from any `Read` stream.
pub fn compute_phase_stats<R: Read>(
    mut reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<Summary, Error> {
    let mut stream = VcfPhaseStatsStream::new(config.clone(), *limits)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        stream.push(&buf[..n])?;
    }
    stream.finish()
}

/// Convenience helper computing phasing statistics from a VCF byte slice.
pub fn compute_phase_stats_bytes(
    vcf: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<Summary, Error> {
    compute_phase_stats(vcf, config, limits)
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser (`schema.moonwater.vcf-phase-stats.v1`)
// ---------------------------------------------------------------------------

pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Config::default());
    }
    let mut p = JsonParser::new(trimmed.as_bytes());
    let cfg = p.parse_config_object()?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after JSON object".to_string(),
        ));
    }
    cfg.validate()?;
    Ok(cfg)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        self.skip_ws();
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` in JSON config",
                expected as char
            ))),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        if self.pos + 4 > self.bytes.len() {
            return Err(Error::InvalidConfig(
                "incomplete \\u escape in JSON string".to_string(),
            ));
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| Error::InvalidConfig("invalid \\u escape in JSON string".to_string()))?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidConfig(
                "invalid hex digit in \\u escape".to_string(),
            ));
        }
        let code = u16::from_str_radix(hex, 16)
            .map_err(|_| Error::InvalidConfig("invalid hex digit in \\u escape".to_string()))?;
        self.pos += 4;
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.skip_ws();
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(Error::InvalidConfig(
                            "unterminated string escape".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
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
                        b'u' => {
                            let hi = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&hi) {
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err(Error::InvalidConfig(
                                        "unpaired UTF-16 high surrogate in JSON string".to_string(),
                                    ));
                                }
                                self.pos += 2;
                                let lo = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err(Error::InvalidConfig(
                                        "invalid UTF-16 low surrogate in JSON string".to_string(),
                                    ));
                                }
                                let code = 0x10000
                                    + (((u32::from(hi) - 0xD800) << 10) | (u32::from(lo) - 0xDC00));
                                char::from_u32(code).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode codepoint".to_string())
                                })?
                            } else if (0xDC00..=0xDFFF).contains(&hi) {
                                return Err(Error::InvalidConfig(
                                    "unexpected UTF-16 low surrogate in JSON string".to_string(),
                                ));
                            } else {
                                char::from_u32(u32::from(hi)).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode codepoint".to_string())
                                })?
                            };
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in JSON string".to_string(),
                            ));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                        && self.bytes[self.pos] >= 0x20
                    {
                        self.pos += 1;
                    }
                    let seg = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                    })?;
                    out.push_str(seg);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig("expected boolean value".to_string()))
        }
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        self.skip_ws();
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(
                "expected non-negative integer".to_string(),
            ));
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(Error::InvalidConfig("expected integer value".to_string()));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(
                "expected integer value, got floating-point number".to_string(),
            ));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid integer token".to_string()))?;
        if s.len() > 1 && s.starts_with('0') {
            return Err(Error::InvalidConfig(
                "leading zeros are not allowed in JSON integers".to_string(),
            ));
        }
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig("integer out of u64 range".to_string()))
    }

    fn parse_opt_string(&mut self) -> Result<Option<String>, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(None)
        } else {
            Ok(Some(self.parse_string()?))
        }
    }

    fn parse_opt_u64(&mut self) -> Result<Option<u64>, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(None)
        } else {
            Ok(Some(self.parse_u64()?))
        }
    }

    fn parse_config_object(&mut self) -> Result<Config, Error> {
        self.expect_byte(b'{')?;
        let mut cfg = Config::default();
        let mut seen = HashSet::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(cfg);
        }
        loop {
            let key = self.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            self.expect_byte(b':')?;
            match key.as_str() {
                "sample" => cfg.sample = self.parse_opt_string()?,
                "passOnly" => cfg.pass_only = self.parse_bool()?,
                "snpOnly" => cfg.snp_only = self.parse_bool()?,
                "genomeLengthBp" => cfg.genome_length_bp = self.parse_opt_u64()?,
                "allowImplicitChromBlock" => cfg.allow_implicit_chrom_block = self.parse_bool()?,
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}` for moonwater.vcf-phase-stats"
                    )));
                }
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in JSON config object".to_string(),
                    ));
                }
            }
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_VCF: &[u8] = concat!(
        "##fileformat=VCFv4.2\n",
        "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n",
        "##FORMAT=<ID=PS,Number=1,Type=Integer,Description=\"Phase set\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tSAMPLE1\n",
        "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:100\n",
        "chr1\t2100\t.\tC\tT\t50\tPASS\t.\tGT:PS\t1|0:100\n",
        "chr1\t3100\t.\tG\tA\t50\tPASS\t.\tGT:PS\t0|1:100\n",
        "chr1\t5000\t.\tA\tAT\t50\tPASS\t.\tGT:PS\t0|1:5000\n",
        "chr1\t5500\t.\tT\tC\t50\tPASS\t.\tGT:PS\t1|0:5000\n",
        "chr1\t9000\t.\tA\tC\t50\tPASS\t.\tGT:PS\t0/1:.\n",
        "chr1\t9500\t.\tG\tT\t50\tLowQual\t.\tGT:PS\t0|1:9500\n",
        "chr2\t1000\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:1000\n",
        "chr2\t2000\t.\tC\tT\t50\tPASS\t.\tGT:PS\t1|0:1000\n",
        "chr2\t8000\t.\tG\tA\t50\tPASS\t.\tGT:PS\t0|1:8000\n",
        "chr2\t9000\t.\tT\tA\t50\tPASS\t.\tGT:PS\t0|1:.\n",
        "chr2\t9500\t.\tA\tT\t50\tPASS\t.\tGT:PS\t1|1:1000\n",
    )
    .as_bytes();

    #[test]
    fn exact_phase_blocks_n50_ng50_and_conservation() {
        let cfg = parse_config(br#"{"genomeLengthBp":10000}"#).unwrap();
        let summary = compute_phase_stats_bytes(SAMPLE_VCF, &cfg, &Limits::default()).unwrap();

        // PASS records: 11 records (LowQual skipped); hom-alt chr2:9500 ignored for het counts.
        // Hets: chr1 has 5 phased (PS 100 span 3000, PS 5000 span 500) + 1 unphased = 6 hets.
        //       chr2 has 3 phased with PS (PS 1000 span 1000, PS 8000 singleton) + 1 phased without PS = 4 hets.
        assert_eq!(summary.sample, "SAMPLE1");
        assert_eq!(summary.records_evaluated, 11);
        assert_eq!(summary.total_het_sites, 10);
        assert_eq!(summary.phased_het_sites, 9);
        assert_eq!(summary.unphased_het_sites, 1);
        assert_eq!(summary.phased_with_ps_sites, 8);
        assert_eq!(summary.phased_without_ps_sites, 1);
        assert_eq!(summary.phased_het_fraction, "0.900000");
        assert_eq!(summary.multi_site_blocks, 3);
        assert_eq!(summary.singleton_blocks, 1);
        assert_eq!(summary.total_phased_span_bp, 4500);
        // Spans desc: [3000, 1000, 500], total=4500, half=2250 -> N50=3000
        assert_eq!(summary.n50_bp, 3000);
        // genomeLengthBp=10000 -> half=5000 > total 4500 -> NG50=0
        assert_eq!(summary.ng50_bp, Some(0));
        assert_eq!(summary.max_block_span_bp, 3000);
        assert_eq!(summary.max_block_variants, 3);

        // Streaming chunk invariance
        for chunk in [1usize, 7, 67, 4096] {
            let mut stream = VcfPhaseStatsStream::new(cfg.clone(), Limits::default()).unwrap();
            for c in SAMPLE_VCF.chunks(chunk) {
                stream.push(c).unwrap();
            }
            let streamed = stream.finish().unwrap();
            assert_eq!(streamed.to_canonical_json(), summary.to_canonical_json());
        }
    }

    #[test]
    fn implicit_chrom_block_and_snp_only_and_multisample_fail_closed() {
        let vcf_implicit = concat!(
            "##fileformat=VCFv4.2\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
            "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT\t0|1\n",
            "chr1\t600\t.\tC\tT\t50\tPASS\t.\tGT\t1|0\n",
        )
        .as_bytes();
        let s_default =
            compute_phase_stats_bytes(vcf_implicit, &Config::default(), &Limits::default())
                .unwrap();
        assert_eq!(s_default.phased_without_ps_sites, 2);
        assert_eq!(s_default.total_phased_span_bp, 0);

        let cfg_impl = parse_config(br#"{"allowImplicitChromBlock":true}"#).unwrap();
        let s_impl =
            compute_phase_stats_bytes(vcf_implicit, &cfg_impl, &Limits::default()).unwrap();
        assert_eq!(s_impl.phased_without_ps_sites, 2);
        assert_eq!(s_impl.multi_site_blocks, 1);
        assert_eq!(s_impl.total_phased_span_bp, 500);
        assert_eq!(s_impl.n50_bp, 500);

        // Multi-sample fail-closed (ADR-0036 §4 Decision #3)
        let vcf_multi = concat!(
            "##fileformat=VCFv4.2\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n",
            "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:100\t0/1:.\n",
        )
        .as_bytes();
        let err = compute_phase_stats_bytes(vcf_multi, &Config::default(), &Limits::default())
            .unwrap_err();
        assert_eq!(err.kind_name(), "ambiguous_sample");
        assert_eq!(err.exit_code(), 3);

        let cfg_s2 = parse_config(br#"{"sample":"S2"}"#).unwrap();
        let s2 = compute_phase_stats_bytes(vcf_multi, &cfg_s2, &Limits::default()).unwrap();
        assert_eq!(s2.sample, "S2");
        assert_eq!(s2.unphased_het_sites, 1);
        assert_eq!(s2.phased_het_sites, 0);
    }
}
