//! Moonwater Microtool: `moonwater.bam-depth`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-depth-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter (Constitution Article 10,
//! ADR-0012 Option 2A reusing `moonwater-bamio` / ADR-0004 `flate2 1.1.11` and
//! internal zero-dependency `moonwater-bedio`).
//! External dependency (via `moonwater-bamio`): `flate2`
//! (`default-features = false, features = ["rust_backend"]`), pure-Rust DEFLATE
//! via `miniz_oxide` + `crc32fast`, zero C dependencies, portable across native,
//! `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(targets)-bounded-state`; inputs `targets` (materialize-index), `alignments` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bam_depth::{compute_depth, Config, Limits, BGZF_EOF_BLOCK};
//!
//! // Minimal valid BGZF-compressed header-only BAM (0 references, 0 records).
//! let mut bam = vec![
//!     0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
//!     0x42, 0x43, 0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80,
//!     0x02, 0x00, 0x7c, 0xb1, 0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
//! ];
//! bam.extend_from_slice(&BGZF_EOF_BLOCK);
//!
//! let targets: &[u8] = b"# empty panel\n";
//! let summary = compute_depth(bam.as_slice(), targets, &Config::default(), &Limits::default())?;
//! assert!(summary.bgzf_eof_present);
//! assert_eq!(summary.target_count, 0);
//! assert_eq!(summary.mean_depth, None);
//! # Ok::<(), moonwater_bam_depth::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read};

use moonwater_bamio::{
    BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, PushBamDecoder, PushBamError,
    FLAG_DUPLICATE, FLAG_QC_FAIL, FLAG_SECONDARY, FLAG_SUPPLEMENTARY,
};
use moonwater_bedio::{
    BedReader, BedRecord, Error as BedIoError, ErrorKind as BedIoErrorKind, Limits as BedIoLimits,
    PushBedDecoder, PushBedError,
};

pub use moonwater_bamio::{
    BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
};
pub use moonwater_bedio::normalize_chrom;

/// Default maximum total BED target bases permitted in native execution (32 Mi bases, ~256 MiB diff array).
///
/// Guards against untrusted multi-gigabase target panels causing OOM; never alters valid outputs within the limit.
pub const DEFAULT_MAX_TOTAL_TARGET_BASES: u64 = 32 * 1024 * 1024;

/// Default coverage depth thresholds (`[1, 10, 20, 30]`).
pub const DEFAULT_DEPTH_THRESHOLDS: &[u64] = &[1, 10, 20, 30];

/// Combined SAMv1 exclusion flags when `primaryOnly == true`:
/// secondary (`0x100`), QC-fail (`0x200`), duplicate (`0x400`), supplementary (`0x800`).
/// (Unmapped `0x4` is always excluded regardless of `primaryOnly`.)
const PRIMARY_ONLY_EXCLUDE_MASK: u16 =
    FLAG_SECONDARY | FLAG_QC_FAIL | FLAG_DUPLICATE | FLAG_SUPPLEMENTARY;

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// the BAM header dictionary and the BED target panel (e.g. `chr1` vs `1`,
/// `chrX` vs `X`, `chrM` vs `MT`/`M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with [`Error::ChromNamingMismatch`] and 0 output bytes when
    /// `targets` is non-empty, the BAM header has `>= 1` reference, 0 target
    /// chromosomes match any BAM header reference verbatim, and at least one
    /// pair matches after canonical contig normalization.
    #[default]
    Reject,
    /// Bypass the naming-convention guardrail and match strictly by exact names.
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

/// Explicit scientific configuration for `moonwater.bam-depth` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Minimum mapping quality (`0..=255`, default `0`).
    /// When `min_mapq > 0`, reads with `mapq == 255` (unavailable) or `mapq < min_mapq` are excluded.
    pub min_mapq: u8,
    /// When `true` (default), exclude unmapped (`0x4`), secondary (`0x100`),
    /// QC-fail (`0x200`), duplicate (`0x400`), and supplementary (`0x800`) reads.
    /// Even when `false`, unmapped (`0x4`), `ref_id < 0`, and `pos < 0` records are always excluded.
    pub primary_only: bool,
    /// When `false` (default), count only `M`, `=`, `X` aligned bases; when `true`,
    /// also count `D` deletion bases (matching `samtools depth -J`). Never counts `N`, `I`, `S`, `H`, `P`.
    pub count_deletions: bool,
    /// Non-empty, strictly increasing array of non-negative depth thresholds (default `[1, 10, 20, 30]`).
    pub depth_thresholds: Vec<u64>,
    /// Silent chromosome-naming mismatch guardrail policy (default [`ChromMismatchPolicy::Reject`]).
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    /// When `true`, fail closed with `missing_bgzf_eof` if the trailing 28-byte BGZF EOF marker is absent.
    pub require_bgzf_eof: bool,
    /// When `true` (default `false`), emit panel QC summary fields (`eligibleMappedReads`,
    /// `onTargetReads`, `onTargetReadFraction`, `dropoutDepth`, `dropoutTargetCount`,
    /// `dropoutTargets`) on the canonical JSON summary (ADR-0018 Phase 3).
    pub include_panel_qc: bool,
    /// Clinical exon drop-out floor (`0..=1_000_000_000`, default `0`) used when `include_panel_qc == true`;
    /// targets with `minDepth < dropout_depth` are listed in `dropoutTargets`.
    pub dropout_depth: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_mapq: 0,
            primary_only: true,
            count_deletions: false,
            depth_thresholds: DEFAULT_DEPTH_THRESHOLDS.to_vec(),
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            require_bgzf_eof: false,
            include_panel_qc: false,
            dropout_depth: 0,
        }
    }
}

impl Config {
    /// Validate invariants on programmatically constructed [`Config`].
    pub fn validate(&self) -> Result<(), Error> {
        if self.depth_thresholds.is_empty() {
            return Err(Error::InvalidConfig(
                "`depthThresholds` must be a non-empty sorted array of unique non-negative integers"
                    .to_string(),
            ));
        }
        for pair in self.depth_thresholds.windows(2) {
            if pair[0] >= pair[1] {
                return Err(Error::InvalidConfig(
                    "`depthThresholds` must be strictly ascending with no duplicates".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BAM bytes permitted before failing with `decompressed_too_large`.
    pub max_decompressed_bytes: u64,
    /// Maximum summed BED target bases permitted before failing with `target_bases_too_large`.
    pub max_total_target_bases: u64,
    /// Maximum bytes allowed for a single BED target line.
    pub max_line_bytes: usize,
    /// Maximum number of BED target records permitted.
    pub max_records: usize,
    /// Maximum reference entries (`n_ref`) permitted in the BAM header dictionary.
    pub max_references: u32,
    /// Maximum byte length (`l_name`) permitted for a single BAM reference sequence name.
    pub max_ref_name_bytes: usize,
    /// Maximum byte length (`l_text`) permitted for the SAM header text.
    pub max_header_text_bytes: usize,
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF inflation.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_total_target_bases: DEFAULT_MAX_TOTAL_TARGET_BASES,
            max_line_bytes: BedIoLimits::DEFAULT_MAX_LINE_BYTES,
            max_records: BedIoLimits::DEFAULT_MAX_RECORDS,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            threads: moonwater_bamio::DEFAULT_THREADS,
        }
    }
}

impl Limits {
    /// Construct execution limits with explicit decompression, target-base, and BED bounds.
    pub const fn new(
        max_decompressed_bytes: u64,
        max_total_target_bases: u64,
        max_line_bytes: usize,
        max_records: usize,
    ) -> Self {
        Self {
            max_decompressed_bytes,
            max_total_target_bases,
            max_line_bytes,
            max_records,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            threads: moonwater_bamio::DEFAULT_THREADS,
        }
    }

    /// Return a copy of these limits with an explicit worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    fn to_bamio(self) -> moonwater_bamio::Limits {
        moonwater_bamio::Limits {
            max_decompressed_bytes: self.max_decompressed_bytes,
            max_references: self.max_references,
            max_ref_name_bytes: self.max_ref_name_bytes,
            max_header_text_bytes: self.max_header_text_bytes,
            threads: self.threads,
        }
    }

    fn to_bedio(self) -> BedIoLimits {
        BedIoLimits::new(self.max_line_bytes, self.max_records)
    }
}

/// Global threshold coverage summary across all target bases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdSummary {
    /// Coverage depth threshold `k`.
    pub depth: u64,
    /// Exact count of target bases with depth `>= k` summed across all BED target rows.
    pub bases_at_least: u64,
    /// Exact 6-decimal `round-half-to-even` string `bases_at_least / total_target_bases`,
    /// or `None` when `total_target_bases == 0`.
    pub fraction_at_least: Option<String>,
}

/// Exact coverage summary for one BED target interval (in original BED input order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDepth {
    pub chrom: String,
    pub start: u64,
    pub end: u64,
    pub length: u64,
    pub name: Option<String>,
    pub total_base_depth: u64,
    pub min_depth: u64,
    pub max_depth: u64,
    pub mean_depth: String,
    /// Pairs `(threshold, bases_at_least)` in ascending numeric `threshold` order.
    pub bases_at_least: Vec<(u64, u64)>,
}

/// One BED target interval flagged below `dropoutDepth` (`minDepth < dropoutDepth`, ADR-0018 Phase 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropoutTarget {
    pub index: u64,
    pub chrom: String,
    pub start: u64,
    pub end: u64,
    pub name: Option<String>,
    pub min_depth: u64,
    pub mean_depth: String,
}

/// Optional somatic/clinical panel QC summary (`includePanelQc = true`, ADR-0018 Phase 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelQcSummary {
    pub eligible_mapped_reads: u64,
    pub on_target_reads: u64,
    pub on_target_read_fraction: Option<String>,
    pub dropout_depth: u64,
    pub dropout_target_count: u64,
    pub dropout_targets: Vec<DropoutTarget>,
}

/// Complete exact summary produced by `moonwater.bam-depth` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepthSummary {
    pub bgzf_eof_present: bool,
    pub target_count: u64,
    pub total_target_bases: u64,
    pub total_base_depth: u64,
    pub mean_depth: Option<String>,
    pub thresholds: Vec<ThresholdSummary>,
    pub targets: Vec<TargetDepth>,
    pub panel_qc: Option<PanelQcSummary>,
}

impl DepthSummary {
    /// Serialize as canonical UTF-8 JSON (lexicographically sorted ASCII keys at every
    /// object level, exact integers/booleans/strings/nulls only, no insignificant
    /// whitespace, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out =
            String::with_capacity(256 + self.thresholds.len() * 64 + self.targets.len() * 192);
        let _ = write!(out, "{{\"bgzfEofPresent\":{}", self.bgzf_eof_present);
        if let Some(qc) = &self.panel_qc {
            let _ = write!(
                out,
                ",\"dropoutDepth\":{},\"dropoutTargetCount\":{},\"dropoutTargets\":[",
                qc.dropout_depth, qc.dropout_target_count
            );
            for (d_idx, dt) in qc.dropout_targets.iter().enumerate() {
                if d_idx > 0 {
                    out.push(',');
                }
                out.push_str("{\"chrom\":");
                push_json_string(&mut out, &dt.chrom);
                let _ = write!(
                    out,
                    ",\"end\":{},\"index\":{},\"meanDepth\":",
                    dt.end, dt.index
                );
                push_json_string(&mut out, &dt.mean_depth);
                let _ = write!(out, ",\"minDepth\":{},\"name\":", dt.min_depth);
                match &dt.name {
                    Some(n) => push_json_string(&mut out, n),
                    None => out.push_str("null"),
                }
                let _ = write!(out, ",\"start\":{}}}", dt.start);
            }
            let _ = write!(
                out,
                "],\"eligibleMappedReads\":{},\"meanDepth\":",
                qc.eligible_mapped_reads
            );
        } else {
            out.push_str(",\"meanDepth\":");
        }
        match &self.mean_depth {
            Some(s) => push_json_string(&mut out, s),
            None => out.push_str("null"),
        }
        if let Some(qc) = &self.panel_qc {
            out.push_str(",\"onTargetReadFraction\":");
            match &qc.on_target_read_fraction {
                Some(s) => push_json_string(&mut out, s),
                None => out.push_str("null"),
            }
            let _ = write!(out, ",\"onTargetReads\":{}", qc.on_target_reads);
        }
        let _ = write!(out, ",\"targetCount\":{},\"targets\":[", self.target_count);

        // Precompute ASCII-lexicographical key order for target `basesAtLeast` maps so
        // object keys always conform to canonical JSON even for mixed-width thresholds (e.g. 5 vs 10).
        let mut key_order: Vec<(String, usize)> = self
            .thresholds
            .iter()
            .enumerate()
            .map(|(idx, t)| (t.depth.to_string(), idx))
            .collect();
        key_order.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

        for (t_idx, target) in self.targets.iter().enumerate() {
            if t_idx > 0 {
                out.push(',');
            }
            out.push_str("{\"basesAtLeast\":{");
            for (k_pos, (key_str, orig_idx)) in key_order.iter().enumerate() {
                if k_pos > 0 {
                    out.push(',');
                }
                let count = target.bases_at_least[*orig_idx].1;
                let _ = write!(out, "\"{key_str}\":{count}");
            }
            out.push_str("},\"chrom\":");
            push_json_string(&mut out, &target.chrom);
            let _ = write!(
                out,
                ",\"end\":{},\"length\":{},\"maxDepth\":{},\"meanDepth\":",
                target.end, target.length, target.max_depth
            );
            push_json_string(&mut out, &target.mean_depth);
            let _ = write!(out, ",\"minDepth\":{},\"name\":", target.min_depth);
            match &target.name {
                Some(name) => push_json_string(&mut out, name),
                None => out.push_str("null"),
            }
            let _ = write!(
                out,
                ",\"start\":{},\"totalBaseDepth\":{}}}",
                target.start, target.total_base_depth
            );
        }

        out.push_str("],\"thresholds\":[");
        for (idx, thr) in self.thresholds.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"basesAtLeast\":{},\"depth\":{},\"fractionAtLeast\":",
                thr.bases_at_least, thr.depth
            );
            match &thr.fraction_at_least {
                Some(s) => push_json_string(&mut out, s),
                None => out.push_str("null"),
            }
            out.push('}');
        }

        let _ = write!(
            out,
            "],\"totalBaseDepth\":{},\"totalTargetBases\":{}}}",
            self.total_base_depth, self.total_target_bases
        );
        out.into_bytes()
    }

    /// Serialize as canonical UTF-8 JSON followed by a single trailing `\n`.
    pub fn to_canonical_json_line(&self) -> Vec<u8> {
        let mut bytes = self.to_canonical_json();
        bytes.push(b'\n');
        bytes
    }
}

/// Structured PHI-safe error returned by `moonwater.bam-depth`.
///
/// Error messages never echo raw BAM read names (`QNAME`), biological sequences (`SEQ`),
/// quality strings (`QUAL`), SAM header lines, auxiliary payloads, or BED column-4 names.
#[derive(Debug)]
pub enum Error {
    /// Binary BAM parsing, BGZF/gzip decompression, or BAM execution limit error on port `alignments`.
    BamIo(BamError),
    /// Plain-text BED3+ parsing or execution limit error on port `targets`.
    BedIo(BedIoError),
    /// BED column 4 (`name`) contained non-UTF-8 bytes.
    InvalidTargetName { line: u64, record: u64 },
    /// BAM header references and BED targets share 0 exact chromosomes while at least one pair
    /// matches after canonical contig normalization under [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        bam_chrom: String,
        target_chrom: String,
    },
    /// Total BED target bases exceeded [`Limits::max_total_target_bases`].
    TargetBasesTooLarge { limit: u64 },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Exact integer counter or coordinate arithmetic overflowed.
    Overflow,
    /// Underlying output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Stable machine-readable snake_case error kind identifier.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::BamIo(err) => err.kind_name(),
            Error::BedIo(err) => bedio_kind_name(err.kind()),
            Error::InvalidTargetName { .. } => "invalid_target_name",
            Error::ChromNamingMismatch { .. } => "chrom_naming_mismatch",
            Error::TargetBasesTooLarge { .. } => "target_bases_too_large",
            Error::InvalidConfig(_) => "invalid_config",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    /// Optional 1-based line number (for `targets` BED errors).
    pub fn line(&self) -> Option<u64> {
        match self {
            Error::BedIo(err) => err.line(),
            Error::InvalidTargetName { line, .. } => Some(*line),
            _ => None,
        }
    }

    /// Optional 0-based record index when known.
    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::BamIo(err) => err.record_index(),
            Error::BedIo(err) => err.record_index(),
            Error::InvalidTargetName { record, .. } => Some(*record),
            _ => None,
        }
    }

    /// Optional named input port (`alignments` or `targets`) that originated the error.
    pub const fn port(&self) -> Option<&'static str> {
        match self {
            Error::BamIo(_) => Some("alignments"),
            Error::BedIo(_)
            | Error::InvalidTargetName { .. }
            | Error::TargetBasesTooLarge { .. } => Some("targets"),
            _ => None,
        }
    }

    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::BamIo(err) => err.is_limit(),
            Error::BedIo(err) => err.is_limit(),
            Error::TargetBasesTooLarge { .. } | Error::Overflow => true,
            Error::InvalidTargetName { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }

    /// Contract CLI exit code (`1` = I/O, `2` = invalid input, `3` = invalid config, `4` = limit/overflow).
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::BamIo(err) => err.exit_code(),
            Error::BedIo(err) => {
                if err.kind() == BedIoErrorKind::Io {
                    1
                } else if err.is_limit() {
                    4
                } else {
                    2
                }
            }
            Error::InvalidConfig(_) => 3,
            Error::TargetBasesTooLarge { .. } | Error::Overflow => 4,
            Error::Io(_) => 1,
            Error::InvalidTargetName { .. } | Error::ChromNamingMismatch { .. } => 2,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BamIo(err) => write!(f, "port `alignments`: {err}"),
            Error::BedIo(err) => write!(f, "port `targets`: {err}"),
            Error::InvalidTargetName { line, record } => write!(
                f,
                "port `targets`: column 4 target name is not valid UTF-8 (line {line}, record {record})"
            ),
            Error::ChromNamingMismatch {
                bam_chrom,
                target_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: BAM header and targets share 0 exact chromosomes, \
                 but BAM `{bam_chrom}` and targets `{target_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::TargetBasesTooLarge { limit } => write!(
                f,
                "port `targets`: total target bases exceed max_total_target_bases limit ({limit} bases)"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "exact integer counter or coordinate overflowed"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BamIo(err) => Some(err),
            Error::BedIo(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::InvalidTargetName { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::TargetBasesTooLarge { .. }
            | Error::InvalidConfig(_)
            | Error::Overflow => None,
        }
    }
}

fn bedio_kind_name(kind: BedIoErrorKind) -> &'static str {
    match kind {
        BedIoErrorKind::CompressedInput => "compressed_input",
        BedIoErrorKind::TooFewFields { .. } => "too_few_fields",
        BedIoErrorKind::InvalidChrom => "invalid_chrom",
        BedIoErrorKind::InvalidStart => "invalid_start",
        BedIoErrorKind::InvalidEnd => "invalid_end",
        BedIoErrorKind::EmptyOrInvertedInterval { .. } => "empty_or_inverted_interval",
        BedIoErrorKind::LineTooLong { .. } => "line_too_long",
        BedIoErrorKind::TooManyRecords { .. } => "too_many_records",
        BedIoErrorKind::AfterError => "after_error",
        BedIoErrorKind::InvalidWrite => "invalid_write",
        BedIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

/// Exact 6-decimal `round-half-to-even` ratio formatter using exact `u128` arithmetic
/// (zero floating-point operations). Returns `None` when `den == 0`.
pub fn format_fixed6_ratio(num: u64, den: u64) -> Option<String> {
    if den == 0 {
        return None;
    }
    const SCALE: u128 = 1_000_000;
    let d = u128::from(den);
    let scaled = u128::from(num) * SCALE;
    let mut q = scaled / d;
    let r = scaled % d;
    let r2 = r * 2;
    if r2 > d || (r2 == d && (q & 1) == 1) {
        q += 1;
    }
    let int_part = q / SCALE;
    let frac_part = q % SCALE;
    Some(format!("{int_part}.{frac_part:06}"))
}

struct TargetSpec {
    chrom: String,
    start: u64,
    end: u64,
    name: Option<String>,
    diff_offset: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
struct TargetEntry {
    start: u64,
    end: u64,
    subtree_max_end: u64,
    diff_offset: usize,
}

/// Build an implicit static augmented interval tree over `entries` (sorted by `(start, end)`).
///
/// Each midpoint `mid = len / 2` stores the maximum `end` across its subrange, enabling
/// `O((k + 1) log T)` half-open overlap queries with zero per-query heap allocations.
fn build_interval_tree(entries: &mut [TargetEntry]) -> u64 {
    if entries.is_empty() {
        return 0;
    }
    let mid = entries.len() / 2;
    let left_max = build_interval_tree(&mut entries[..mid]);
    let right_max = build_interval_tree(&mut entries[mid + 1..]);
    let max_end = entries[mid].end.max(left_max).max(right_max);
    entries[mid].subtree_max_end = max_end;
    max_end
}

/// Apply `+1` per-base coverage across `[seg_start, seg_end)` to every overlapping target
/// in `entries` via its difference-array slice inside `diff`.
/// Returns `true` if at least one target overlapped `[seg_start, seg_end)`.
fn accumulate_segment(
    entries: &[TargetEntry],
    diff: &mut [i64],
    seg_start: u64,
    seg_end: u64,
) -> Result<bool, Error> {
    if entries.is_empty() || seg_start >= seg_end {
        return Ok(false);
    }
    // Depth of balanced midpoint binary tree over <= usize::MAX elements is <= 64.
    let mut stack: [(usize, usize); 65] = [(0, 0); 65];
    let mut sp = 0usize;
    stack[sp] = (0, entries.len());
    sp += 1;
    let mut hit = false;

    while sp > 0 {
        sp -= 1;
        let (lo, hi) = stack[sp];
        if lo >= hi {
            continue;
        }
        let mid = lo + (hi - lo) / 2;
        let node = &entries[mid];
        if node.subtree_max_end <= seg_start {
            continue;
        }
        if node.start < seg_end && mid + 1 < hi {
            stack[sp] = (mid + 1, hi);
            sp += 1;
        }
        if node.start < seg_end && seg_start < node.end {
            hit = true;
            let clip_start = (seg_start.max(node.start) - node.start) as usize;
            let clip_end = (seg_end.min(node.end) - node.start) as usize;
            let a = node.diff_offset + clip_start;
            let b = node.diff_offset + clip_end;
            diff[a] = diff[a].checked_add(1).ok_or(Error::Overflow)?;
            diff[b] = diff[b].checked_sub(1).ok_or(Error::Overflow)?;
        }
        if lo < mid {
            stack[sp] = (lo, mid);
            sp += 1;
        }
    }
    Ok(hit)
}

fn update_min_mismatch(
    min_mismatch: &mut Option<(String, String)>,
    bam_chrom: &str,
    target_chrom: &str,
) {
    let replace = match min_mismatch {
        None => true,
        Some((cur_bam, cur_tgt)) => {
            (bam_chrom.as_bytes(), target_chrom.as_bytes())
                < (cur_bam.as_bytes(), cur_tgt.as_bytes())
        }
    };
    if replace {
        *min_mismatch = Some((bam_chrom.to_string(), target_chrom.to_string()));
    }
}

fn extract_bed_name(
    extra_fields: Option<&[u8]>,
    line: u64,
    record: u64,
) -> Result<Option<String>, Error> {
    let Some(extra) = extra_fields else {
        return Ok(None);
    };
    let col4 = match extra.iter().position(|&b| b == b'\t') {
        Some(tab) => &extra[..tab],
        None => extra,
    };
    if col4.is_empty() {
        return Ok(None);
    }
    let name = std::str::from_utf8(col4).map_err(|_| Error::InvalidTargetName { line, record })?;
    Ok(Some(name.to_string()))
}

fn parse_targets<RT: BufRead>(
    targets_reader: RT,
    limits: &Limits,
) -> Result<(Vec<TargetSpec>, u64), Error> {
    let mut bed_reader = BedReader::with_limits(targets_reader, limits.to_bedio());
    let mut bed_rec = BedRecord::default();
    let mut targets: Vec<TargetSpec> = Vec::new();
    let mut total_target_bases: u64 = 0;

    while bed_reader.read_record(&mut bed_rec).map_err(Error::BedIo)? {
        let len = bed_rec.len();
        total_target_bases =
            total_target_bases
                .checked_add(len)
                .ok_or(Error::TargetBasesTooLarge {
                    limit: limits.max_total_target_bases,
                })?;
        if total_target_bases > limits.max_total_target_bases {
            return Err(Error::TargetBasesTooLarge {
                limit: limits.max_total_target_bases,
            });
        }
        let rec_idx = bed_reader.records_read().saturating_sub(1);
        let name = extract_bed_name(
            bed_reader.current_extra_fields(),
            bed_reader.lines_read(),
            rec_idx,
        )?;
        targets.push(TargetSpec {
            chrom: bed_rec.chrom.clone(),
            start: bed_rec.start,
            end: bed_rec.end,
            name,
            diff_offset: None,
        });
    }

    Ok((targets, total_target_bases))
}

struct IndexedDepthState {
    targets_by_ref: Vec<Vec<TargetEntry>>,
    diff: Vec<i64>,
}

/// Shared incremental depth accumulator used by both [`compute_depth`] and [`BamDepthStream`].
struct DepthAccumulator {
    config: Config,
    targets: Vec<TargetSpec>,
    total_target_bases: u64,
    eligible_mapped_reads: u64,
    on_target_reads: u64,
    indexed: Option<IndexedDepthState>,
}

impl DepthAccumulator {
    fn new(config: Config, targets: Vec<TargetSpec>, total_target_bases: u64) -> Self {
        Self {
            config,
            targets,
            total_target_bases,
            eligible_mapped_reads: 0,
            on_target_reads: 0,
            indexed: None,
        }
    }

    #[inline]
    fn is_header_initialized(&self) -> bool {
        self.indexed.is_some()
    }

    fn init_bam_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        if self.indexed.is_some() {
            return Ok(());
        }

        let n_ref = header.references.len();
        let mut ref_name_to_id: HashMap<&str, usize> = HashMap::with_capacity(n_ref);
        for (idx, r) in header.references.iter().enumerate() {
            ref_name_to_id.entry(r.name.as_str()).or_insert(idx);
        }

        // Map targets to BAM ref_ids and enforce `chromMismatchPolicy` before allocating or streaming.
        let mut targets_by_ref: Vec<Vec<TargetEntry>> = (0..n_ref).map(|_| Vec::new()).collect();
        let mut total_diff_slots: usize = 0;
        let mut any_exact_chrom_match = false;

        for target in &mut self.targets {
            if let Some(&ref_id) = ref_name_to_id.get(target.chrom.as_str()) {
                any_exact_chrom_match = true;
                let len_usize =
                    usize::try_from(target.end - target.start).map_err(|_| Error::Overflow)?;
                let slots = len_usize.checked_add(1).ok_or(Error::Overflow)?;
                let offset = total_diff_slots;
                total_diff_slots = total_diff_slots.checked_add(slots).ok_or(Error::Overflow)?;
                target.diff_offset = Some(offset);
                targets_by_ref[ref_id].push(TargetEntry {
                    start: target.start,
                    end: target.end,
                    subtree_max_end: 0,
                    diff_offset: offset,
                });
            }
        }

        if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
            && !self.targets.is_empty()
            && n_ref > 0
            && !any_exact_chrom_match
        {
            let mut bam_norm_to_min: HashMap<String, &str> = HashMap::with_capacity(n_ref);
            for r in &header.references {
                let norm = normalize_chrom(&r.name);
                match bam_norm_to_min.get_mut(&norm) {
                    Some(existing) => {
                        if r.name.as_bytes() < existing.as_bytes() {
                            *existing = r.name.as_str();
                        }
                    }
                    None => {
                        bam_norm_to_min.insert(norm, r.name.as_str());
                    }
                }
            }
            let mut min_mismatch: Option<(String, String)> = None;
            for target in &self.targets {
                let norm = normalize_chrom(&target.chrom);
                if let Some(&bam_chrom) = bam_norm_to_min.get(&norm) {
                    update_min_mismatch(&mut min_mismatch, bam_chrom, &target.chrom);
                }
            }
            if let Some((bam_chrom, target_chrom)) = min_mismatch {
                return Err(Error::ChromNamingMismatch {
                    bam_chrom,
                    target_chrom,
                });
            }
        }

        // Build per-ref_id implicit static augmented interval trees.
        for entries in &mut targets_by_ref {
            if !entries.is_empty() {
                entries.sort_unstable_by_key(|e| (e.start, e.end));
                build_interval_tree(entries);
            }
        }

        // Single contiguous flat difference array across all matched targets.
        let diff: Vec<i64> = vec![0i64; total_diff_slots];
        self.indexed = Some(IndexedDepthState {
            targets_by_ref,
            diff,
        });
        Ok(())
    }

    fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        if self.indexed.is_none() {
            self.init_bam_header(header)?;
        }

        // Always exclude unmapped (`0x4`), unplaced (`ref_id < 0`), or unpositioned (`pos < 0`).
        if rec.is_unmapped() || rec.ref_id() < 0 || rec.pos() < 0 {
            return Ok(());
        }
        if self.config.primary_only && (rec.flag() & PRIMARY_ONLY_EXCLUDE_MASK) != 0 {
            return Ok(());
        }
        if self.config.min_mapq > 0 && (rec.mapq() == 255 || rec.mapq() < self.config.min_mapq) {
            return Ok(());
        }

        // Validate effective CIGAR (including SAMv1 §4.2.2 `CG:B,I` long CIGARs) consistently.
        let cigar_ops = rec.effective_cigar_ops().map_err(Error::BamIo)?;
        self.eligible_mapped_reads = self
            .eligible_mapped_reads
            .checked_add(1)
            .ok_or(Error::Overflow)?;
        let indexed = self
            .indexed
            .as_mut()
            .expect("BAM header indexed before record accumulation");
        let tree = &indexed.targets_by_ref[rec.ref_id() as usize];
        if tree.is_empty() {
            return Ok(());
        }

        let mut ref_pos = rec.pos() as u64;
        let mut pending: Option<(u64, u64)> = None;
        let mut hit_target = false;

        for (op, len) in cigar_ops {
            if len == 0 {
                continue;
            }
            let len_u64 = u64::from(len);
            match op {
                CigarOp::Match | CigarOp::Equal | CigarOp::Diff => {
                    let seg_end = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                    pending = Some(match pending {
                        Some((s, _)) => (s, seg_end),
                        None => (ref_pos, seg_end),
                    });
                    ref_pos = seg_end;
                }
                CigarOp::Del => {
                    let seg_end = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                    if self.config.count_deletions {
                        pending = Some(match pending {
                            Some((s, _)) => (s, seg_end),
                            None => (ref_pos, seg_end),
                        });
                    } else if let Some((s, e)) = pending.take() {
                        hit_target |= accumulate_segment(tree, &mut indexed.diff, s, e)?;
                    }
                    ref_pos = seg_end;
                }
                CigarOp::RefSkip => {
                    if let Some((s, e)) = pending.take() {
                        hit_target |= accumulate_segment(tree, &mut indexed.diff, s, e)?;
                    }
                    ref_pos = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                }
                CigarOp::Ins | CigarOp::SoftClip | CigarOp::HardClip | CigarOp::Pad => {}
            }
        }
        if let Some((s, e)) = pending {
            hit_target |= accumulate_segment(tree, &mut indexed.diff, s, e)?;
        }
        if hit_target {
            self.on_target_reads = self.on_target_reads.checked_add(1).ok_or(Error::Overflow)?;
        }
        Ok(())
    }

    fn finish(self, bgzf_eof_present: bool) -> Result<DepthSummary, Error> {
        let diff = self.indexed.map(|st| st.diff).unwrap_or_default();
        let thresholds = &self.config.depth_thresholds;
        let mut global_total_base_depth: u64 = 0;
        let mut global_thr_counts = vec![0u64; thresholds.len()];
        let mut target_results: Vec<TargetDepth> = Vec::with_capacity(self.targets.len());

        for target in self.targets {
            let len = target.end - target.start;
            let mut target_sum: u64 = 0;
            let mut min_d: u64;
            let mut max_d: u64 = 0;
            let mut thr_counts = vec![0u64; thresholds.len()];

            if let Some(offset) = target.diff_offset {
                let len_usize = len as usize;
                min_d = u64::MAX;
                let mut running: i64 = 0;
                for &delta in &diff[offset..offset + len_usize] {
                    running += delta;
                    debug_assert!(running >= 0);
                    let d = running as u64;
                    target_sum = target_sum.checked_add(d).ok_or(Error::Overflow)?;
                    if d < min_d {
                        min_d = d;
                    }
                    if d > max_d {
                        max_d = d;
                    }
                    for (j, &k) in thresholds.iter().enumerate() {
                        if d >= k {
                            thr_counts[j] += 1;
                        } else {
                            break;
                        }
                    }
                }
            } else {
                min_d = 0;
                for (j, &k) in thresholds.iter().enumerate() {
                    if k == 0 {
                        thr_counts[j] = len;
                    } else {
                        break;
                    }
                }
            }

            global_total_base_depth = global_total_base_depth
                .checked_add(target_sum)
                .ok_or(Error::Overflow)?;
            for (j, &cnt) in thr_counts.iter().enumerate() {
                global_thr_counts[j] = global_thr_counts[j]
                    .checked_add(cnt)
                    .ok_or(Error::Overflow)?;
            }

            let mean_depth =
                format_fixed6_ratio(target_sum, len).expect("valid BED interval has length >= 1");
            let bases_at_least: Vec<(u64, u64)> =
                thresholds.iter().copied().zip(thr_counts).collect();

            target_results.push(TargetDepth {
                chrom: target.chrom,
                start: target.start,
                end: target.end,
                length: len,
                name: target.name,
                total_base_depth: target_sum,
                min_depth: min_d,
                max_depth: max_d,
                mean_depth,
                bases_at_least,
            });
        }

        let target_count = target_results.len() as u64;
        let global_mean_depth = if target_count == 0 {
            None
        } else {
            format_fixed6_ratio(global_total_base_depth, self.total_target_bases)
        };
        let threshold_summaries: Vec<ThresholdSummary> = thresholds
            .iter()
            .copied()
            .zip(global_thr_counts)
            .map(|(depth, bases_at_least)| ThresholdSummary {
                depth,
                bases_at_least,
                fraction_at_least: format_fixed6_ratio(bases_at_least, self.total_target_bases),
            })
            .collect();

        let panel_qc = if self.config.include_panel_qc {
            let mut dropout_targets = Vec::new();
            for (idx, t) in target_results.iter().enumerate() {
                if t.min_depth < self.config.dropout_depth {
                    dropout_targets.push(DropoutTarget {
                        index: idx as u64,
                        chrom: t.chrom.clone(),
                        start: t.start,
                        end: t.end,
                        name: t.name.clone(),
                        min_depth: t.min_depth,
                        mean_depth: t.mean_depth.clone(),
                    });
                }
            }
            let dropout_target_count = dropout_targets.len() as u64;
            Some(PanelQcSummary {
                eligible_mapped_reads: self.eligible_mapped_reads,
                on_target_reads: self.on_target_reads,
                on_target_read_fraction: format_fixed6_ratio(
                    self.on_target_reads,
                    self.eligible_mapped_reads,
                ),
                dropout_depth: self.config.dropout_depth,
                dropout_target_count,
                dropout_targets,
            })
        } else {
            None
        };

        Ok(DepthSummary {
            bgzf_eof_present,
            target_count,
            total_target_bases: self.total_target_bases,
            total_base_depth: global_total_base_depth,
            mean_depth: global_mean_depth,
            thresholds: threshold_summaries,
            targets: target_results,
            panel_qc,
        })
    }
}

fn map_push_error(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(bam_err) => Error::BamIo(bam_err),
        PushBamError::Callback(cb_err) => cb_err,
    }
}

fn extra_fields_from_line(line: &[u8]) -> Option<&[u8]> {
    let mut tabs = 0usize;
    for (idx, &b) in line.iter().enumerate() {
        if b == b'\t' {
            tabs += 1;
            if tabs == 3 {
                return Some(&line[idx + 1..]);
            }
        }
    }
    None
}

enum DepthStreamPhase {
    ReceivingTargets {
        config: Config,
        limits: Limits,
        decoder: Box<PushBedDecoder>,
        targets: Vec<TargetSpec>,
        total_target_bases: u64,
    },
    StreamingAlignments {
        decoder: Box<PushBamDecoder>,
        acc: DepthAccumulator,
    },
    AlignmentsEnded {
        acc: DepthAccumulator,
        bgzf_eof_present: bool,
    },
    Poisoned,
}

/// Push-based incremental `moonwater.bam-depth` session (`ADR-0013` / `moonwater-stream-v1`).
///
/// Ingests port `targets` (plain-text BED3+) incrementally via [`PushBedDecoder`],
/// validates and indexes targets on [`Self::end_targets`], then streams port `alignments`
/// (BGZF/gzip BAM) record-by-record in `O(1)` memory per record via [`PushBamDecoder`],
/// sharing 100% of parsing, interval-tree accumulation, and canonical JSON logic with [`compute_depth`].
pub struct BamDepthStream {
    phase: DepthStreamPhase,
}

impl BamDepthStream {
    /// Create a new push-streaming depth session after validating `config`.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let decoder = Box::new(PushBedDecoder::with_limits(limits.to_bedio()));
        Ok(Self {
            phase: DepthStreamPhase::ReceivingTargets {
                config,
                limits,
                decoder,
                targets: Vec::new(),
                total_target_bases: 0,
            },
        })
    }

    /// Push a chunk of plain-text BED3+ bytes to port `targets`.
    pub fn push_targets(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let res = match &mut self.phase {
            DepthStreamPhase::ReceivingTargets {
                limits,
                decoder,
                targets,
                total_target_bases,
                ..
            } => {
                let max_total = limits.max_total_target_bases;
                decoder
                    .push(chunk, &mut |rec, raw_line, line_no, rec_idx| {
                        let len = rec.len();
                        *total_target_bases = total_target_bases
                            .checked_add(len)
                            .ok_or(Error::TargetBasesTooLarge { limit: max_total })?;
                        if *total_target_bases > max_total {
                            return Err(Error::TargetBasesTooLarge { limit: max_total });
                        }
                        let name =
                            extract_bed_name(extra_fields_from_line(raw_line), line_no, rec_idx)?;
                        targets.push(TargetSpec {
                            chrom: rec.chrom.clone(),
                            start: rec.start,
                            end: rec.end,
                            name,
                            diff_offset: None,
                        });
                        Ok(())
                    })
                    .map_err(|e| match e {
                        PushBedError::Decode(be) => Error::BedIo(be),
                        PushBedError::Callback(ce) => ce,
                    })
            }
            DepthStreamPhase::Poisoned => {
                return Err(Error::InvalidConfig(
                    "bam-depth stream has already failed".to_string(),
                ));
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "cannot push port `targets` after targets EOF".to_string(),
                ));
            }
        };
        if res.is_err() {
            self.phase = DepthStreamPhase::Poisoned;
        }
        res
    }

    /// Signal EOF on port `targets`, finalize BED3+ target validation, and
    /// initialize the BAM push decoder.
    pub fn end_targets(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, DepthStreamPhase::Poisoned);
        match phase {
            DepthStreamPhase::ReceivingTargets {
                config,
                limits,
                mut decoder,
                mut targets,
                mut total_target_bases,
            } => {
                let max_total = limits.max_total_target_bases;
                decoder
                    .finish(&mut |rec, raw_line, line_no, rec_idx| {
                        let len = rec.len();
                        total_target_bases = total_target_bases
                            .checked_add(len)
                            .ok_or(Error::TargetBasesTooLarge { limit: max_total })?;
                        if total_target_bases > max_total {
                            return Err(Error::TargetBasesTooLarge { limit: max_total });
                        }
                        let name =
                            extract_bed_name(extra_fields_from_line(raw_line), line_no, rec_idx)?;
                        targets.push(TargetSpec {
                            chrom: rec.chrom.clone(),
                            start: rec.start,
                            end: rec.end,
                            name,
                            diff_offset: None,
                        });
                        Ok(())
                    })
                    .map_err(|e| match e {
                        PushBedError::Decode(be) => Error::BedIo(be),
                        PushBedError::Callback(ce) => ce,
                    })?;
                let bam_decoder = Box::new(PushBamDecoder::with_require_bgzf_eof(
                    limits.to_bamio(),
                    config.require_bgzf_eof,
                ));
                let acc = DepthAccumulator::new(config, targets, total_target_bases);
                self.phase = DepthStreamPhase::StreamingAlignments {
                    decoder: bam_decoder,
                    acc,
                };
                Ok(())
            }
            DepthStreamPhase::Poisoned => Err(Error::InvalidConfig(
                "bam-depth stream has already failed".to_string(),
            )),
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `targets` has already reached EOF".to_string(),
                ))
            }
        }
    }

    /// Push a chunk of compressed BAM bytes to port `alignments`.
    pub fn push_alignments(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let DepthStreamPhase::StreamingAlignments { decoder, acc } = &mut self.phase else {
            return Err(Error::InvalidConfig(
                "port `alignments` is not active".to_string(),
            ));
        };
        decoder
            .push(chunk, &mut |header, rec| acc.observe_record(header, rec))
            .map_err(map_push_error)?;
        if !acc.is_header_initialized() {
            if let Some(header) = decoder.header() {
                acc.init_bam_header(header)?;
            }
        }
        Ok(())
    }

    /// Signal EOF on port `alignments`, verify trailers and `requireBgzfEof`, and
    /// drop the BAM decoder before final prefix-sum summary generation.
    pub fn end_alignments(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, DepthStreamPhase::Poisoned);
        match phase {
            DepthStreamPhase::StreamingAlignments {
                mut decoder,
                mut acc,
            } => {
                let (header, bgzf_eof_present) = decoder
                    .finish(&mut |hdr, rec| acc.observe_record(hdr, rec))
                    .map_err(map_push_error)?;
                if !acc.is_header_initialized() {
                    acc.init_bam_header(&header)?;
                }
                drop(decoder);
                self.phase = DepthStreamPhase::AlignmentsEnded {
                    acc,
                    bgzf_eof_present,
                };
                Ok(())
            }
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `alignments` is not active".to_string(),
                ))
            }
        }
    }

    /// Compute and return the final exact [`DepthSummary`] after both ports reached EOF.
    pub fn finish(self) -> Result<DepthSummary, Error> {
        match self.phase {
            DepthStreamPhase::AlignmentsEnded {
                acc,
                bgzf_eof_present,
            } => acc.finish(bgzf_eof_present),
            _ => Err(Error::InvalidConfig(
                "cannot finish bam-depth stream before both `targets` and `alignments` reach EOF"
                    .to_string(),
            )),
        }
    }
}

/// Record-level `moonwater.bam-depth` sink for fused multi-consumer BAM pipelines
/// (Constitution Article 13).
///
/// Shares 100% of BED target indexing, CIGAR traversal, difference-array prefix
/// sums, and canonical JSON logic with [`compute_depth`] while allowing a fused
/// recipe runner to decompress BGZF and decode each [`BamRecordBuf`] once.
pub struct BamDepthRecordSink {
    acc: DepthAccumulator,
}

impl BamDepthRecordSink {
    /// Parse `targets_reader`, validate `config`, and construct a record-level BAM depth sink.
    pub fn new<RT: BufRead>(
        targets_reader: RT,
        config: Config,
        limits: &Limits,
    ) -> Result<Self, Error> {
        config.validate()?;
        if limits.threads == 0 {
            return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
        }
        let (targets, total_target_bases) = parse_targets(targets_reader, limits)?;
        Ok(Self {
            acc: DepthAccumulator::new(config, targets, total_target_bases),
        })
    }

    /// Map target chromosomes against a shared decoded [`BamHeader`] and enforce `chromMismatchPolicy`.
    pub fn init_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        self.acc.init_bam_header(header)
    }

    /// Observe one already-decoded [`BamRecordBuf`] from a shared BAM stream.
    pub fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        self.acc.observe_record(header, rec)
    }

    /// Finalize exact [`DepthSummary`], enforcing `config.require_bgzf_eof`.
    pub fn finish(
        mut self,
        header: &BamHeader,
        bgzf_eof_present: bool,
    ) -> Result<DepthSummary, Error> {
        if self.acc.config.require_bgzf_eof && !bgzf_eof_present {
            return Err(Error::BamIo(BamError::MissingBgzfEof));
        }
        if !self.acc.is_header_initialized() {
            self.acc.init_bam_header(header)?;
        }
        self.acc.finish(bgzf_eof_present)
    }
}

/// Compute exact per-base coverage depth from a BGZF/gzip-compressed SAMv1 §4.2 BAM
/// stream (`alignments`) across plain-text BED3+ intervals (`targets`).
pub fn compute_depth<RB: Read, RT: BufRead>(
    alignments: RB,
    targets_reader: RT,
    config: &Config,
    limits: &Limits,
) -> Result<DepthSummary, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    // 1. Parse all BED3+ target intervals in exact input order while enforcing `max_total_target_bases`.
    let (targets, total_target_bases) = parse_targets(targets_reader, limits)?;

    // 2. Open BAM reader and inspect the reference sequence dictionary.
    let mut bam_reader = BamReader::new(alignments, limits.to_bamio()).map_err(Error::BamIo)?;
    let header = bam_reader.header().clone();

    // 3. Map targets to BAM ref_ids and enforce `chromMismatchPolicy` before allocating or streaming.
    let mut acc = DepthAccumulator::new(config.clone(), targets, total_target_bases);
    acc.init_bam_header(&header)?;

    // 4. Stream BAM alignment records with zero per-read heap allocations.
    let mut rec = BamRecordBuf::new();
    while bam_reader.next_record(&mut rec).map_err(Error::BamIo)? {
        acc.observe_record(&header, &rec)?;
    }

    let bgzf_eof_present = bam_reader
        .finish(config.require_bgzf_eof)
        .map_err(Error::BamIo)?;

    // 5. Prefix-sum each target's difference array in exact BED input order.
    acc.finish(bgzf_eof_present)
}

/// Parse strict scientific configuration JSON for `moonwater.bam-depth` v1.0.0.
///
/// Accepts `{}` (resolving all defaults) or any subset of:
/// `minMapq`, `primaryOnly`, `countDeletions`, `depthThresholds`,
/// `chromMismatchPolicy`, `requireBgzfEof`.
/// Rejects unknown keys, duplicate keys, wrong JSON types, invalid threshold arrays,
/// invalid UTF-8, or trailing bytes with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let mut parser = JsonParser::new(text.as_bytes());
    parser.skip_ws();
    parser.expect_byte(b'{', "config must be a JSON object")?;
    parser.skip_ws();

    let mut config = Config::default();
    let mut seen_min_mapq = false;
    let mut seen_primary_only = false;
    let mut seen_count_deletions = false;
    let mut seen_depth_thresholds = false;
    let mut seen_chrom_mismatch = false;
    let mut seen_require_eof = false;
    let mut seen_include_panel_qc = false;
    let mut seen_dropout_depth = false;

    if parser.peek() == Some(b'}') {
        parser.pos += 1;
    } else {
        loop {
            parser.skip_ws();
            let key = parser.parse_string()?;
            parser.skip_ws();
            parser.expect_byte(b':', "expected `:` after object key")?;
            parser.skip_ws();

            match key.as_str() {
                "minMapq" => {
                    if seen_min_mapq {
                        return Err(Error::InvalidConfig("duplicate key `minMapq`".to_string()));
                    }
                    seen_min_mapq = true;
                    let val = parser.parse_u64("minMapq")?;
                    if val > 255 {
                        return Err(Error::InvalidConfig(format!(
                            "`minMapq` ({val}) must be an integer in 0..=255"
                        )));
                    }
                    config.min_mapq = val as u8;
                }
                "primaryOnly" => {
                    if seen_primary_only {
                        return Err(Error::InvalidConfig(
                            "duplicate key `primaryOnly`".to_string(),
                        ));
                    }
                    seen_primary_only = true;
                    config.primary_only = parser.parse_bool("primaryOnly")?;
                }
                "countDeletions" => {
                    if seen_count_deletions {
                        return Err(Error::InvalidConfig(
                            "duplicate key `countDeletions`".to_string(),
                        ));
                    }
                    seen_count_deletions = true;
                    config.count_deletions = parser.parse_bool("countDeletions")?;
                }
                "depthThresholds" => {
                    if seen_depth_thresholds {
                        return Err(Error::InvalidConfig(
                            "duplicate key `depthThresholds`".to_string(),
                        ));
                    }
                    seen_depth_thresholds = true;
                    config.depth_thresholds = parser.parse_u64_array("depthThresholds")?;
                }
                "chromMismatchPolicy" => {
                    if seen_chrom_mismatch {
                        return Err(Error::InvalidConfig(
                            "duplicate key `chromMismatchPolicy`".to_string(),
                        ));
                    }
                    seen_chrom_mismatch = true;
                    let raw = parser.parse_string()?;
                    config.chrom_mismatch_policy = ChromMismatchPolicy::parse(&raw)?;
                }
                "requireBgzfEof" => {
                    if seen_require_eof {
                        return Err(Error::InvalidConfig(
                            "duplicate key `requireBgzfEof`".to_string(),
                        ));
                    }
                    seen_require_eof = true;
                    config.require_bgzf_eof = parser.parse_bool("requireBgzfEof")?;
                }
                "includePanelQc" => {
                    if seen_include_panel_qc {
                        return Err(Error::InvalidConfig(
                            "duplicate key `includePanelQc`".to_string(),
                        ));
                    }
                    seen_include_panel_qc = true;
                    config.include_panel_qc = parser.parse_bool("includePanelQc")?;
                }
                "dropoutDepth" => {
                    if seen_dropout_depth {
                        return Err(Error::InvalidConfig(
                            "duplicate key `dropoutDepth`".to_string(),
                        ));
                    }
                    seen_dropout_depth = true;
                    config.dropout_depth = parser.parse_u64("dropoutDepth")?;
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }

            parser.skip_ws();
            match parser.peek() {
                Some(b',') => parser.pos += 1,
                Some(b'}') => {
                    parser.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config JSON object".to_string(),
                    ));
                }
            }
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes in config JSON".to_string(),
        ));
    }

    config.validate()?;
    Ok(config)
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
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
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, want: u8, msg: &str) -> Result<(), Error> {
        if self.peek() == Some(want) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::InvalidConfig(msg.to_string()))
        }
    }

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "`{field}` must be a JSON boolean (`true` or `false`)"
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a non-negative integer"
            )));
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(Error::InvalidConfig(format!(
                        "`{field}` has invalid leading zero in JSON integer"
                    )));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` must be a non-negative integer"
                )));
            }
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an integer, not a floating-point number"
            )));
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig(format!("invalid integer in `{field}`")))?;
        slice.parse::<u64>().map_err(|_| {
            Error::InvalidConfig(format!("`{field}` integer out of range (expected u64)"))
        })
    }

    fn parse_u64_array(&mut self, field: &str) -> Result<Vec<u64>, Error> {
        self.expect_byte(b'[', &format!("`{field}` must be a JSON array"))?;
        self.skip_ws();
        let mut values = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(values);
        }
        loop {
            self.skip_ws();
            values.push(self.parse_u64(field)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(format!(
                        "expected `,` or `]` inside `{field}` array"
                    )));
                }
            }
        }
        Ok(values)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"', "expected JSON string")?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos).ok_or_else(|| {
                        Error::InvalidConfig("unterminated JSON string escape".to_string())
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
                        b'u' => {
                            let hex = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| {
                                Error::InvalidConfig("truncated \\uXXXX escape".to_string())
                            })?;
                            let hex_str = std::str::from_utf8(hex).map_err(|_| {
                                Error::InvalidConfig("invalid \\uXXXX escape".to_string())
                            })?;
                            let code = u32::from_str_radix(hex_str, 16).map_err(|_| {
                                Error::InvalidConfig(format!("invalid \\u escape `\\u{hex_str}`"))
                            })?;
                            self.pos += 4;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                Error::InvalidConfig(format!(
                                    "unsupported scalar U+{code:04X} in config"
                                ))
                            })?;
                            out.push(ch);
                        }
                        other => {
                            return Err(Error::InvalidConfig(format!(
                                "unsupported JSON escape `\\{}`",
                                other as char
                            )));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                _ => {
                    let slice = &self.bytes[self.pos - 1..];
                    let ch = std::str::from_utf8(slice)
                        .ok()
                        .and_then(|s| s.chars().next())
                        .ok_or_else(|| {
                            Error::InvalidConfig("invalid UTF-8 in config string".to_string())
                        })?;
                    self.pos += ch.len_utf8() - 1;
                    out.push(ch);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed6_ratio_exact_round_half_to_even() {
        assert_eq!(format_fixed6_ratio(0, 0), None);
        assert_eq!(format_fixed6_ratio(0, 5).as_deref(), Some("0.000000"));
        assert_eq!(format_fixed6_ratio(25, 2).as_deref(), Some("12.500000"));
        assert_eq!(format_fixed6_ratio(10, 3).as_deref(), Some("3.333333"));
        assert_eq!(format_fixed6_ratio(20, 3).as_deref(), Some("6.666667"));
        // Exact half ties: round to even
        assert_eq!(
            format_fixed6_ratio(1, 2_000_000).as_deref(),
            Some("0.000000")
        );
        assert_eq!(
            format_fixed6_ratio(3, 2_000_000).as_deref(),
            Some("0.000002")
        );
        assert_eq!(
            format_fixed6_ratio(5, 2_000_000).as_deref(),
            Some("0.000002")
        );
        assert_eq!(
            format_fixed6_ratio(7, 2_000_000).as_deref(),
            Some("0.000004")
        );
    }

    #[test]
    fn parse_config_defaults_and_rejections() {
        let def = parse_config(b"{}").unwrap();
        assert_eq!(def, Config::default());

        let custom = parse_config(
            br#"{
                "minMapq": 20,
                "primaryOnly": false,
                "countDeletions": true,
                "depthThresholds": [0, 1, 5, 10],
                "chromMismatchPolicy": "ignore",
                "requireBgzfEof": true
            }"#,
        )
        .unwrap();
        assert_eq!(custom.min_mapq, 20);
        assert!(!custom.primary_only);
        assert!(custom.count_deletions);
        assert_eq!(custom.depth_thresholds, vec![0, 1, 5, 10]);
        assert_eq!(custom.chrom_mismatch_policy, ChromMismatchPolicy::Ignore);
        assert!(custom.require_bgzf_eof);

        for bad in [
            b"[]".as_slice(),
            b"{\"unknown\":1}",
            b"{\"minMapq\":256}",
            b"{\"minMapq\":-1}",
            b"{\"minMapq\":1.5}",
            b"{\"minMapq\":true}",
            b"{\"primaryOnly\":1}",
            b"{\"countDeletions\":\"false\"}",
            b"{\"depthThresholds\":[]}",
            b"{\"depthThresholds\":[10,1]}",
            b"{\"depthThresholds\":[5,5]}",
            b"{\"depthThresholds\":[-1,1]}",
            b"{\"depthThresholds\":[1.0]}",
            b"{\"chromMismatchPolicy\":\"warn\"}",
            b"{\"requireBgzfEof\":0}",
            b"{\"minMapq\":1,\"minMapq\":2}",
            b"{} trailing",
        ] {
            let err = parse_config(bad).unwrap_err();
            assert_eq!(
                err.exit_code(),
                3,
                "expected exit 3 for {}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn canonical_json_sorts_bases_at_least_keys_lexicographically() {
        let summary = DepthSummary {
            bgzf_eof_present: true,
            target_count: 1,
            total_target_bases: 10,
            total_base_depth: 50,
            mean_depth: Some("5.000000".to_string()),
            thresholds: vec![
                ThresholdSummary {
                    depth: 1,
                    bases_at_least: 10,
                    fraction_at_least: Some("1.000000".to_string()),
                },
                ThresholdSummary {
                    depth: 5,
                    bases_at_least: 8,
                    fraction_at_least: Some("0.800000".to_string()),
                },
                ThresholdSummary {
                    depth: 10,
                    bases_at_least: 2,
                    fraction_at_least: Some("0.200000".to_string()),
                },
            ],
            targets: vec![TargetDepth {
                chrom: "chr1".to_string(),
                start: 0,
                end: 10,
                length: 10,
                name: Some("ex1".to_string()),
                total_base_depth: 50,
                min_depth: 2,
                max_depth: 12,
                mean_depth: "5.000000".to_string(),
                bases_at_least: vec![(1, 10), (5, 8), (10, 2)],
            }],
            panel_qc: None,
        };
        let json = String::from_utf8(summary.to_canonical_json()).unwrap();
        // ASCII key order in object: "1", "10", "5"
        assert!(
            json.contains(r#""basesAtLeast":{"1":10,"10":2,"5":8}"#),
            "json was: {json}"
        );
        // Numeric order in thresholds array: 1, 5, 10
        assert!(
            json.contains(
                r#""thresholds":[{"basesAtLeast":10,"depth":1,"fractionAtLeast":"1.000000"},{"basesAtLeast":8,"depth":5,"fractionAtLeast":"0.800000"},{"basesAtLeast":2,"depth":10,"fractionAtLeast":"0.200000"}]"#
            ),
            "json was: {json}"
        );
    }

    #[test]
    fn panel_qc_reports_on_target_reads_and_dropout_targets() {
        let bam = include_bytes!("../fixtures/sample.bam");
        let targets = include_bytes!("../fixtures/targets.bed");
        let plain = compute_depth(
            bam.as_slice(),
            targets.as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();
        let plain_json = String::from_utf8(plain.to_canonical_json()).unwrap();
        assert!(!plain_json.contains("onTargetReads"));
        assert!(!plain_json.contains("dropoutTargets"));

        let cfg = parse_config(br#"{"includePanelQc":true,"dropoutDepth":2}"#).unwrap();
        let res =
            compute_depth(bam.as_slice(), targets.as_slice(), &cfg, &Limits::default()).unwrap();
        let qc = res.panel_qc.as_ref().expect("panel_qc populated");
        assert!(qc.eligible_mapped_reads >= qc.on_target_reads);
        assert!(qc.on_target_reads > 0);
        assert!(qc.on_target_read_fraction.is_some());
        assert_eq!(qc.dropout_depth, 2);
        let expected_dropouts = res.targets.iter().filter(|t| t.min_depth < 2).count() as u64;
        assert_eq!(qc.dropout_target_count, expected_dropouts);
        let json = String::from_utf8(res.to_canonical_json()).unwrap();
        assert!(json.contains("\"dropoutDepth\":2"));
        assert!(json.contains("\"onTargetReadFraction\":"));
    }
}
