//! Moonwater Microtool: `moonwater.bam-chimeric`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-chimeric-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter (Constitution Article 10,
//! ADR-0012 Option 2A & ADR-0018 Phase 2 reusing `moonwater-bamio` / ADR-0004
//! `flate2 1.1.11` and internal zero-dependency `moonwater-bedio`).
//! External dependency (via `moonwater-bamio`): `flate2`
//! (`default-features = false, features = ["rust_backend"]`), pure-Rust DEFLATE
//! via `miniz_oxide` + `crc32fast`, zero C dependencies, portable across native,
//! `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(targets)-bounded-state`; inputs `genes` (materialize-index),
//! `alignments` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter`
//! on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bam_chimeric::{extract_chimeric, Config, Limits, BGZF_EOF_BLOCK};
//!
//! // Minimal valid BGZF-compressed header-only BAM (0 references, 0 records).
//! let mut bam = vec![
//!     0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
//!     0x42, 0x43, 0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80,
//!     0x02, 0x00, 0x7c, 0xb1, 0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
//! ];
//! bam.extend_from_slice(&BGZF_EOF_BLOCK);
//!
//! let genes: &[u8] = b"# empty gene model\n";
//! let report = extract_chimeric(bam.as_slice(), genes, &Config::default(), &Limits::default())?;
//! assert!(report.bgzf_eof_present);
//! assert_eq!(report.candidate_count, 0);
//! # Ok::<(), moonwater_bam_chimeric::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read};

use moonwater_bamio::{
    AuxValue, BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, PushBamDecoder, PushBamError,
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

/// Default maximum distinct `(chrom5p, strand5p, chrom3p, strand3p, bp5p, bp3p)`
/// breakpoint pairs tracked in native execution (1,000,000 unique pairs).
pub const DEFAULT_MAX_UNIQUE_BREAKPOINTS: usize = 1_000_000;

/// Combined SAMv1 exclusion flags when `primaryOnly == true`:
/// secondary (`0x100`), QC-fail (`0x200`), duplicate (`0x400`), supplementary (`0x800`).
const PRIMARY_ONLY_EXCLUDE_MASK: u16 =
    FLAG_SECONDARY | FLAG_QC_FAIL | FLAG_DUPLICATE | FLAG_SUPPLEMENTARY;

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// the BAM header dictionary and the BED gene intervals (e.g. `chr1` vs `1`,
/// `chrX` vs `X`, `chrM` vs `MT`/`M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with [`Error::ChromNamingMismatch`] and 0 output bytes when
    /// `genes` is non-empty, the BAM header has `>= 1` reference, 0 gene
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

/// Genomic alignment strand (`+` or `-`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Strand {
    /// Forward strand (`+`, sorts before `-` matching ASCII `'+' < '-'`).
    Plus,
    /// Reverse strand (`-`).
    Minus,
}

impl Strand {
    #[inline]
    pub const fn flip(self) -> Self {
        match self {
            Strand::Plus => Strand::Minus,
            Strand::Minus => Strand::Plus,
        }
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Strand::Plus => "+",
            Strand::Minus => "-",
        }
    }
}

/// Deterministic oncology chimeric event classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    InterchromosomalFusion,
    InterchromosomalChimera,
    IntrachromosomalFusion,
    IntrachromosomalChimera,
    SameGeneItd,
}

impl EventType {
    pub const fn as_str(self) -> &'static str {
        match self {
            EventType::InterchromosomalFusion => "interchromosomal_fusion",
            EventType::InterchromosomalChimera => "interchromosomal_chimera",
            EventType::IntrachromosomalFusion => "intrachromosomal_fusion",
            EventType::IntrachromosomalChimera => "intrachromosomal_chimera",
            EventType::SameGeneItd => "same_gene_itd",
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-chimeric` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Minimum MAPQ (`0..=255`, default `20`) applied to both primary and `SA:Z:` partner segments.
    /// When `> 0`, segments with `mapq == 255` (SAMv1 unavailable sentinel) or `mapq < min_mapq` are excluded.
    pub min_mapq: u8,
    /// Minimum CIGAR reference-aligned bases (`M`/`=`/`X`, default `25`, must be `>= 1`) per segment.
    pub min_aligned_bases: u64,
    /// Minimum total soft+hard clip bases (`S`+`H`, default `15`) per surviving chimeric segment.
    pub min_clip_bases: u64,
    /// Maximum `L_inf` breakpoint distance in bp for connected-component clustering (default `50`).
    pub cluster_distance: u64,
    /// Minimum supporting split-read junction observations required per emitted cluster (default `2`, must be `>= 1`).
    pub min_supporting_reads: u64,
    /// Minimum `|bp5p - bp3p|` distance for same-chromosome clusters unless `same_gene` with `allow_same_gene_itd` (default `10000`).
    pub min_intrachrom_distance: u64,
    /// When `true` (default), retain same-gene intrachromosomal splits (e.g. `FLT3-ITD`) regardless of `min_intrachrom_distance`.
    pub allow_same_gene_itd: bool,
    /// When `true` (default), merge each directed junction with its exact physical reverse-complement.
    pub canonicalize_orientation: bool,
    /// When `true` (default), exclude secondary (`0x100`), QC-fail (`0x200`), duplicate (`0x400`),
    /// and supplementary (`0x800`) records so each chimeric read is counted once via its primary `SA:Z:` tag.
    pub primary_only: bool,
    /// Silent chromosome-naming mismatch guardrail policy (default [`ChromMismatchPolicy::Reject`]).
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    /// When `true`, fail closed with `missing_bgzf_eof` if the trailing 28-byte BGZF EOF marker is absent.
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_mapq: 20,
            min_aligned_bases: 25,
            min_clip_bases: 15,
            cluster_distance: 50,
            min_supporting_reads: 2,
            min_intrachrom_distance: 10_000,
            allow_same_gene_itd: true,
            canonicalize_orientation: true,
            primary_only: true,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate invariants on programmatically constructed [`Config`].
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_aligned_bases == 0 {
            return Err(Error::InvalidConfig(
                "`minAlignedBases` must be >= 1".to_string(),
            ));
        }
        if self.min_supporting_reads == 0 {
            return Err(Error::InvalidConfig(
                "`minSupportingReads` must be >= 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BAM bytes permitted on port `alignments`.
    pub max_decompressed_bytes: u64,
    /// Maximum reference sequences (`n_ref`) permitted in the BAM header dictionary.
    pub max_references: u32,
    /// Maximum byte length (`l_name`) permitted for a single BAM reference sequence name.
    pub max_ref_name_bytes: usize,
    /// Maximum byte length (`l_text`) permitted for the BAM SAM header text.
    pub max_header_text_bytes: usize,
    /// Maximum single BED line byte length on port `genes`.
    pub max_line_bytes: usize,
    /// Maximum BED gene interval count on port `genes`.
    pub max_records: usize,
    /// Maximum distinct `(chrom5p, strand5p, chrom3p, strand3p, bp5p, bp3p)` breakpoint pairs tracked.
    pub max_unique_breakpoints: usize,
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF inflation.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_line_bytes: BedIoLimits::DEFAULT_MAX_LINE_BYTES,
            max_records: BedIoLimits::DEFAULT_MAX_RECORDS,
            max_unique_breakpoints: DEFAULT_MAX_UNIQUE_BREAKPOINTS,
            threads: moonwater_bamio::DEFAULT_THREADS,
        }
    }
}

impl Limits {
    /// Construct execution limits with explicit ceilings.
    pub const fn new(
        max_decompressed_bytes: u64,
        max_line_bytes: usize,
        max_records: usize,
        max_unique_breakpoints: usize,
    ) -> Self {
        Self {
            max_decompressed_bytes,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_line_bytes,
            max_records,
            max_unique_breakpoints,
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
        BedIoLimits {
            max_line_bytes: self.max_line_bytes,
            max_records: self.max_records,
        }
    }
}

/// One clustered, annotated chimeric / gene-fusion candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FusionCandidate {
    pub chrom_5p: String,
    pub bp_5p: u64,
    pub bp_5p_min: u64,
    pub bp_5p_max: u64,
    pub strand_5p: Strand,
    pub gene_5p: Option<String>,
    pub chrom_3p: String,
    pub bp_3p: u64,
    pub bp_3p_min: u64,
    pub bp_3p_max: u64,
    pub strand_3p: Strand,
    pub gene_3p: Option<String>,
    pub fusion_name: Option<String>,
    pub event_type: EventType,
    pub supporting_reads: u64,
    pub forward_reads: u64,
    pub reverse_reads: u64,
    pub mean_mapq_5p: String,
    pub mean_mapq_3p: String,
    pub mean_aligned_bases_5p: String,
    pub mean_aligned_bases_3p: String,
}

/// Complete deterministic report emitted by `moonwater.bam-chimeric` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChimericReport {
    pub bgzf_eof_present: bool,
    pub gene_count: u64,
    pub records_scanned: u64,
    pub eligible_records: u64,
    pub chimeric_reads: u64,
    pub junctions_observed: u64,
    pub candidate_count: u64,
    pub candidates: Vec<FusionCandidate>,
}

impl ChimericReport {
    /// Serialize as canonical UTF-8 JSON (lexicographically sorted ASCII keys at every
    /// object level, exact integers/booleans/strings/nulls only, no insignificant
    /// whitespace, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.candidates.len() * 384);
        let _ = write!(
            out,
            "{{\"bgzfEofPresent\":{},\"candidateCount\":{},\"candidates\":[",
            self.bgzf_eof_present, self.candidate_count
        );

        for (idx, c) in self.candidates.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"bp3p\":{},\"bp3pMax\":{},\"bp3pMin\":{},\"bp5p\":{},\"bp5pMax\":{},\"bp5pMin\":{},\"chrom3p\":",
                c.bp_3p, c.bp_3p_max, c.bp_3p_min, c.bp_5p, c.bp_5p_max, c.bp_5p_min
            );
            push_json_string(&mut out, &c.chrom_3p);
            out.push_str(",\"chrom5p\":");
            push_json_string(&mut out, &c.chrom_5p);
            out.push_str(",\"eventType\":");
            push_json_string(&mut out, c.event_type.as_str());
            let _ = write!(out, ",\"forwardReads\":{},\"fusionName\":", c.forward_reads);
            match &c.fusion_name {
                Some(name) => push_json_string(&mut out, name),
                None => out.push_str("null"),
            }
            out.push_str(",\"gene3p\":");
            match &c.gene_3p {
                Some(g) => push_json_string(&mut out, g),
                None => out.push_str("null"),
            }
            out.push_str(",\"gene5p\":");
            match &c.gene_5p {
                Some(g) => push_json_string(&mut out, g),
                None => out.push_str("null"),
            }
            out.push_str(",\"meanAlignedBases3p\":");
            push_json_string(&mut out, &c.mean_aligned_bases_3p);
            out.push_str(",\"meanAlignedBases5p\":");
            push_json_string(&mut out, &c.mean_aligned_bases_5p);
            out.push_str(",\"meanMapq3p\":");
            push_json_string(&mut out, &c.mean_mapq_3p);
            out.push_str(",\"meanMapq5p\":");
            push_json_string(&mut out, &c.mean_mapq_5p);
            let _ = write!(out, ",\"reverseReads\":{},\"strand3p\":", c.reverse_reads);
            push_json_string(&mut out, c.strand_3p.as_str());
            out.push_str(",\"strand5p\":");
            push_json_string(&mut out, c.strand_5p.as_str());
            let _ = write!(out, ",\"supportingReads\":{}}}", c.supporting_reads);
        }

        let _ = write!(
            out,
            "],\"chimericReads\":{},\"eligibleRecords\":{},\"geneCount\":{},\"junctionsObserved\":{},\"recordsScanned\":{}}}",
            self.chimeric_reads,
            self.eligible_records,
            self.gene_count,
            self.junctions_observed,
            self.records_scanned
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

/// Fail-closed errors returned by `moonwater.bam-chimeric` (Error Contract v2).
///
/// Diagnostics never echo read names (`QNAME`), raw sequences, or raw `SA:Z:` strings.
#[derive(Debug)]
pub enum Error {
    BamIo(BamError),
    BedIo(BedIoError),
    InvalidGeneName {
        line: u64,
        record: u64,
    },
    InvalidSaTag {
        record: u64,
        reason: &'static str,
    },
    UnknownSaReference {
        record: u64,
    },
    ChromNamingMismatch {
        bam_chrom: String,
        gene_chrom: String,
    },
    TooManyBreakpoints {
        limit: usize,
    },
    InvalidConfig(String),
    Overflow,
    Io(io::Error),
}

impl Error {
    /// Stable Moonwater Error Contract v2 exit code (`1`..=`4`).
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidConfig(_) => 3,
            Error::BamIo(err) => err.exit_code(),
            Error::BedIo(err) => match err.kind() {
                BedIoErrorKind::Io => 1,
                BedIoErrorKind::LineTooLong { .. } | BedIoErrorKind::TooManyRecords { .. } => 4,
                _ => 2,
            },
            Error::TooManyBreakpoints { .. } | Error::Overflow => 4,
            Error::InvalidGeneName { .. }
            | Error::InvalidSaTag { .. }
            | Error::UnknownSaReference { .. }
            | Error::ChromNamingMismatch { .. } => 2,
        }
    }

    /// Stable machine-readable `kind` name for WASM ABI error envelopes.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::BamIo(err) => err.kind_name(),
            Error::BedIo(err) => bedio_kind_name(err.kind()),
            Error::InvalidGeneName { .. } => "invalid_gene_name",
            Error::InvalidSaTag { .. } => "invalid_sa_tag",
            Error::UnknownSaReference { .. } => "unknown_sa_reference",
            Error::ChromNamingMismatch { .. } => "chrom_naming_mismatch",
            Error::TooManyBreakpoints { .. } => "too_many_breakpoints",
            Error::InvalidConfig(_) => "invalid_config",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    /// Returns `true` when this error represents an execution limit breach (exit code `4`).
    pub fn is_limit(&self) -> bool {
        self.exit_code() == 4
    }

    /// Optional 1-based line number (populated for BED `genes` errors).
    pub fn line(&self) -> Option<u64> {
        match self {
            Error::BedIo(err) => err.line(),
            Error::InvalidGeneName { line, .. } => Some(*line),
            _ => None,
        }
    }

    /// Optional 1-based record index.
    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::BamIo(err) => err.record_index(),
            Error::BedIo(err) => err.record_index(),
            Error::InvalidGeneName { record, .. } => Some(*record),
            Error::InvalidSaTag { record, .. } | Error::UnknownSaReference { record } => {
                Some(*record)
            }
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BamIo(err) => write!(f, "port `alignments`: {err}"),
            Error::BedIo(err) => write!(f, "port `genes`: {err}"),
            Error::InvalidGeneName { line, record } => write!(
                f,
                "port `genes`: column 4 gene name is not valid UTF-8 (line {line}, record {record})"
            ),
            Error::InvalidSaTag { record, reason } => write!(
                f,
                "port `alignments`: malformed SA:Z auxiliary tag at record {record}: {reason}"
            ),
            Error::UnknownSaReference { record } => write!(
                f,
                "port `alignments`: SA:Z reference sequence at record {record} is absent from BAM @SQ header"
            ),
            Error::ChromNamingMismatch {
                bam_chrom,
                gene_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: BAM header and genes share 0 exact chromosomes, \
                 but BAM `{bam_chrom}` and genes `{gene_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::TooManyBreakpoints { limit } => write!(
                f,
                "distinct chimeric breakpoint pairs exceed max_unique_breakpoints limit ({limit})"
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
            Error::InvalidGeneName { .. }
            | Error::InvalidSaTag { .. }
            | Error::UnknownSaReference { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::TooManyBreakpoints { .. }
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
pub fn format_fixed6_ratio(num: u128, den: u64) -> Option<String> {
    if den == 0 {
        return None;
    }
    const SCALE: u128 = 1_000_000;
    let d = u128::from(den);
    let scaled = num.checked_mul(SCALE)?;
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

#[derive(Debug, Clone)]
struct GeneInterval {
    start: u64,
    end: u64,
    subtree_max_end: u64,
    name: Option<String>,
}

/// Build an implicit static augmented interval tree over `entries` sorted by `(start, end)`.
fn build_gene_tree(entries: &mut [GeneInterval]) -> u64 {
    if entries.is_empty() {
        return 0;
    }
    let mid = entries.len() / 2;
    let left_max = build_gene_tree(&mut entries[..mid]);
    let right_max = build_gene_tree(&mut entries[mid + 1..]);
    let max_end = entries[mid].end.max(left_max).max(right_max);
    entries[mid].subtree_max_end = max_end;
    max_end
}

/// Query all intervals `[start, end)` containing 0-based `anchor` and return the
/// byte-lexicographically smallest non-empty non-`.` gene name, if any.
fn lookup_gene_at(entries: &[GeneInterval], anchor: u64) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let mut best: Option<&str> = None;
    let mut stack: [(usize, usize); 65] = [(0, 0); 65];
    let mut sp = 0usize;
    stack[sp] = (0, entries.len());
    sp += 1;

    while sp > 0 {
        sp -= 1;
        let (lo, hi) = stack[sp];
        if lo >= hi {
            continue;
        }
        let mid = lo + (hi - lo) / 2;
        let node = &entries[mid];
        if node.subtree_max_end <= anchor {
            continue;
        }
        if node.start <= anchor && anchor < node.end {
            if let Some(name) = node.name.as_deref() {
                best = match best {
                    None => Some(name),
                    Some(prev) if name.as_bytes() < prev.as_bytes() => Some(name),
                    Some(prev) => Some(prev),
                };
            }
        }
        if mid + 1 < hi && node.start <= anchor {
            stack[sp] = (mid + 1, hi);
            sp += 1;
        }
        if lo < mid {
            stack[sp] = (lo, mid);
            sp += 1;
        }
    }

    best.map(str::to_string)
}

#[derive(Debug, Default)]
struct GeneIndex {
    gene_count: u64,
    by_chrom: HashMap<String, Vec<GeneInterval>>,
    chrom_order: Vec<String>,
}

impl GeneIndex {
    fn parse<R: BufRead>(reader: R, limits: &Limits) -> Result<Self, Error> {
        let mut bed_reader = BedReader::with_limits(reader, limits.to_bedio());
        let mut rec = BedRecord::default();
        let mut by_chrom: HashMap<String, Vec<GeneInterval>> = HashMap::new();
        let mut chrom_order: Vec<String> = Vec::new();
        let mut gene_count: u64 = 0;

        while bed_reader.read_record(&mut rec).map_err(Error::BedIo)? {
            let chrom = rec.chrom.clone();
            let rec_idx = bed_reader.records_read();
            let name = match bed_reader.current_extra_fields() {
                Some(extra) => {
                    let first = extra.split(|&b| b == b'\t').next().unwrap_or(&[]);
                    let s = std::str::from_utf8(first).map_err(|_| Error::InvalidGeneName {
                        line: bed_reader.lines_read(),
                        record: rec_idx,
                    })?;
                    if s.is_empty() || s == "." {
                        None
                    } else {
                        Some(s.to_string())
                    }
                }
                None => None,
            };
            if !by_chrom.contains_key(&chrom) {
                chrom_order.push(chrom.clone());
            }
            by_chrom.entry(chrom).or_default().push(GeneInterval {
                start: rec.start,
                end: rec.end,
                subtree_max_end: 0,
                name,
            });
            gene_count = gene_count.checked_add(1).ok_or(Error::Overflow)?;
        }

        for entries in by_chrom.values_mut() {
            entries.sort_unstable_by_key(|e| (e.start, e.end));
            build_gene_tree(entries);
        }

        Ok(Self {
            gene_count,
            by_chrom,
            chrom_order,
        })
    }

    fn check_chrom_mismatch(
        &self,
        header: &BamHeader,
        policy: ChromMismatchPolicy,
    ) -> Result<(), Error> {
        if policy != ChromMismatchPolicy::Reject
            || self.gene_count == 0
            || header.references.is_empty()
        {
            return Ok(());
        }

        let mut bam_exact: HashMap<&str, usize> = HashMap::with_capacity(header.references.len());
        let mut bam_norm: HashMap<String, &str> = HashMap::with_capacity(header.references.len());
        for (idx, r) in header.references.iter().enumerate() {
            bam_exact.insert(r.name.as_str(), idx);
            let norm = normalize_chrom(&r.name);
            bam_norm.entry(norm).or_insert(r.name.as_str());
        }

        let mut any_exact = false;
        let mut first_norm_pair: Option<(String, String)> = None;
        for g_chrom in &self.chrom_order {
            if bam_exact.contains_key(g_chrom.as_str()) {
                any_exact = true;
                break;
            }
            if first_norm_pair.is_none() {
                let norm = normalize_chrom(g_chrom);
                if let Some(&bam_name) = bam_norm.get(&norm) {
                    first_norm_pair = Some((bam_name.to_string(), g_chrom.clone()));
                }
            }
        }

        if !any_exact {
            if let Some((bam_chrom, gene_chrom)) = first_norm_pair {
                return Err(Error::ChromNamingMismatch {
                    bam_chrom,
                    gene_chrom,
                });
            }
        }
        Ok(())
    }

    fn annotate_5p(&self, chrom: &str, strand: Strand, bp: u64) -> Option<String> {
        let entries = self.by_chrom.get(chrom)?;
        let anchor = match strand {
            Strand::Plus => bp.saturating_sub(1),
            Strand::Minus => bp,
        };
        lookup_gene_at(entries, anchor)
    }

    fn annotate_3p(&self, chrom: &str, strand: Strand, bp: u64) -> Option<String> {
        let entries = self.by_chrom.get(chrom)?;
        let anchor = match strand {
            Strand::Plus => bp,
            Strand::Minus => bp.saturating_sub(1),
        };
        lookup_gene_at(entries, anchor)
    }
}

#[derive(Debug, Clone, Copy)]
struct CigarMetrics {
    leading_clip: u64,
    trailing_clip: u64,
    total_clip: u64,
    aligned_bases: u64,
    query_aligned_span: u64,
    ref_span: u64,
}

fn summarize_bam_cigar<I>(ops: I) -> Result<CigarMetrics, Error>
where
    I: IntoIterator<Item = (CigarOp, u32)>,
{
    let mut seen_non_clip = false;
    let mut leading_clip = 0u64;
    let mut trailing_clip = 0u64;
    let mut total_clip = 0u64;
    let mut aligned_bases = 0u64;
    let mut query_aligned_span = 0u64;
    let mut ref_span = 0u64;

    for (op, len) in ops {
        if len == 0 {
            continue;
        }
        let n = u64::from(len);
        match op {
            CigarOp::SoftClip | CigarOp::HardClip => {
                total_clip = total_clip.checked_add(n).ok_or(Error::Overflow)?;
                if !seen_non_clip {
                    leading_clip = leading_clip.checked_add(n).ok_or(Error::Overflow)?;
                } else {
                    trailing_clip = trailing_clip.checked_add(n).ok_or(Error::Overflow)?;
                }
            }
            CigarOp::Match | CigarOp::Equal | CigarOp::Diff => {
                seen_non_clip = true;
                trailing_clip = 0;
                aligned_bases = aligned_bases.checked_add(n).ok_or(Error::Overflow)?;
                query_aligned_span = query_aligned_span.checked_add(n).ok_or(Error::Overflow)?;
                ref_span = ref_span.checked_add(n).ok_or(Error::Overflow)?;
            }
            CigarOp::Ins => {
                seen_non_clip = true;
                trailing_clip = 0;
                query_aligned_span = query_aligned_span.checked_add(n).ok_or(Error::Overflow)?;
            }
            CigarOp::Del | CigarOp::RefSkip => {
                seen_non_clip = true;
                trailing_clip = 0;
                ref_span = ref_span.checked_add(n).ok_or(Error::Overflow)?;
            }
            CigarOp::Pad => {
                seen_non_clip = true;
                trailing_clip = 0;
            }
        }
    }

    Ok(CigarMetrics {
        leading_clip,
        trailing_clip,
        total_clip,
        aligned_bases,
        query_aligned_span,
        ref_span,
    })
}

fn parse_sa_cigar(raw: &[u8], record_index: u64) -> Result<CigarMetrics, Error> {
    if raw.is_empty() || raw == b"*" {
        return Err(Error::InvalidSaTag {
            record: record_index,
            reason: "empty or `*` CIGAR",
        });
    }
    let mut idx = 0usize;
    let mut seen_non_clip = false;
    let mut leading_clip = 0u64;
    let mut trailing_clip = 0u64;
    let mut total_clip = 0u64;
    let mut aligned_bases = 0u64;
    let mut query_aligned_span = 0u64;
    let mut ref_span = 0u64;

    while idx < raw.len() {
        let num_start = idx;
        let mut n = 0u64;
        while idx < raw.len() && raw[idx].is_ascii_digit() {
            n = n
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(raw[idx] - b'0')))
                .ok_or(Error::InvalidSaTag {
                    record: record_index,
                    reason: "CIGAR length overflow",
                })?;
            idx += 1;
        }
        if idx == num_start || idx >= raw.len() || n == 0 {
            return Err(Error::InvalidSaTag {
                record: record_index,
                reason: "invalid CIGAR operation syntax",
            });
        }
        let op = raw[idx];
        idx += 1;
        match op {
            b'S' | b'H' => {
                total_clip = total_clip.checked_add(n).ok_or(Error::Overflow)?;
                if !seen_non_clip {
                    leading_clip = leading_clip.checked_add(n).ok_or(Error::Overflow)?;
                } else {
                    trailing_clip = trailing_clip.checked_add(n).ok_or(Error::Overflow)?;
                }
            }
            b'M' | b'=' | b'X' => {
                seen_non_clip = true;
                trailing_clip = 0;
                aligned_bases = aligned_bases.checked_add(n).ok_or(Error::Overflow)?;
                query_aligned_span = query_aligned_span.checked_add(n).ok_or(Error::Overflow)?;
                ref_span = ref_span.checked_add(n).ok_or(Error::Overflow)?;
            }
            b'I' => {
                seen_non_clip = true;
                trailing_clip = 0;
                query_aligned_span = query_aligned_span.checked_add(n).ok_or(Error::Overflow)?;
            }
            b'D' | b'N' => {
                seen_non_clip = true;
                trailing_clip = 0;
                ref_span = ref_span.checked_add(n).ok_or(Error::Overflow)?;
            }
            b'P' => {
                seen_non_clip = true;
                trailing_clip = 0;
            }
            _ => {
                return Err(Error::InvalidSaTag {
                    record: record_index,
                    reason: "unknown CIGAR operation character",
                });
            }
        }
    }

    Ok(CigarMetrics {
        leading_clip,
        trailing_clip,
        total_clip,
        aligned_bases,
        query_aligned_span,
        ref_span,
    })
}

#[derive(Debug, Clone)]
struct AlignedSegment {
    ref_id: usize,
    ref_start: u64,
    ref_end: u64,
    strand: Strand,
    q_start: u64,
    q_end: u64,
    mapq: u8,
    aligned_bases: u64,
}

impl AlignedSegment {
    fn from_metrics(
        ref_id: usize,
        ref_start: u64,
        strand: Strand,
        mapq: u8,
        m: CigarMetrics,
        config: &Config,
    ) -> Result<Option<Self>, Error> {
        if m.ref_span == 0 || m.query_aligned_span == 0 {
            return Ok(None);
        }
        if m.aligned_bases < config.min_aligned_bases || m.total_clip < config.min_clip_bases {
            return Ok(None);
        }
        if config.min_mapq > 0 && (mapq == 255 || mapq < config.min_mapq) {
            return Ok(None);
        }
        let ref_end = ref_start.checked_add(m.ref_span).ok_or(Error::Overflow)?;
        let q_start = match strand {
            Strand::Plus => m.leading_clip,
            Strand::Minus => m.trailing_clip,
        };
        let q_end = q_start
            .checked_add(m.query_aligned_span)
            .ok_or(Error::Overflow)?;
        Ok(Some(Self {
            ref_id,
            ref_start,
            ref_end,
            strand,
            q_start,
            q_end,
            mapq,
            aligned_bases: m.aligned_bases,
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    chrom_5p: String,
    strand_5p: Strand,
    chrom_3p: String,
    strand_3p: Strand,
}

#[derive(Debug, Clone, Copy, Default)]
struct PointStats {
    count: u64,
    forward_count: u64,
    reverse_count: u64,
    mapq_5p_sum: u128,
    mapq_3p_sum: u128,
    aligned_5p_sum: u128,
    aligned_3p_sum: u128,
}

struct ChimericAccumulator {
    config: Config,
    limits: Limits,
    genes: GeneIndex,
    ref_names: Vec<String>,
    ref_lookup: HashMap<String, usize>,
    header_initialized: bool,
    records_scanned: u64,
    eligible_records: u64,
    chimeric_reads: u64,
    junctions_observed: u64,
    unique_breakpoints: usize,
    /// `GroupKey -> (bp5p, bp3p) -> PointStats`
    groups: BTreeMap<GroupKey, BTreeMap<(u64, u64), PointStats>>,
    /// Reusable per-read segment buffer.
    segments_buf: Vec<AlignedSegment>,
}

impl ChimericAccumulator {
    fn new(config: Config, limits: Limits, genes: GeneIndex) -> Self {
        Self {
            config,
            limits,
            genes,
            ref_names: Vec::new(),
            ref_lookup: HashMap::new(),
            header_initialized: false,
            records_scanned: 0,
            eligible_records: 0,
            chimeric_reads: 0,
            junctions_observed: 0,
            unique_breakpoints: 0,
            groups: BTreeMap::new(),
            segments_buf: Vec::with_capacity(8),
        }
    }

    fn is_header_initialized(&self) -> bool {
        self.header_initialized
    }

    fn init_bam_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        self.genes
            .check_chrom_mismatch(header, self.config.chrom_mismatch_policy)?;
        self.ref_names = header.references.iter().map(|r| r.name.clone()).collect();
        self.ref_lookup = HashMap::with_capacity(self.ref_names.len());
        for (idx, name) in self.ref_names.iter().enumerate() {
            self.ref_lookup.insert(name.clone(), idx);
        }
        self.header_initialized = true;
        Ok(())
    }

    fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        if !self.header_initialized {
            self.init_bam_header(header)?;
        }

        self.records_scanned = self.records_scanned.checked_add(1).ok_or(Error::Overflow)?;

        if rec.is_unmapped() || rec.ref_id() < 0 || rec.pos() < 0 {
            return Ok(());
        }
        if self.config.primary_only && (rec.flag() & PRIMARY_ONLY_EXCLUDE_MASK) != 0 {
            return Ok(());
        }

        self.eligible_records = self
            .eligible_records
            .checked_add(1)
            .ok_or(Error::Overflow)?;

        let record_index = rec.record_index();
        let mut sa_bytes: Option<&[u8]> = None;
        for field_res in rec.aux_iter() {
            let field = field_res.map_err(Error::BamIo)?;
            if field.tag == *b"SA" {
                if sa_bytes.is_some() {
                    return Err(Error::InvalidSaTag {
                        record: record_index,
                        reason: "duplicate SA tag on record",
                    });
                }
                match field.value {
                    AuxValue::String(b) => sa_bytes = Some(b),
                    _ => {
                        return Err(Error::InvalidSaTag {
                            record: record_index,
                            reason: "SA tag is not string type Z",
                        });
                    }
                }
            }
        }

        let Some(sa_raw) = sa_bytes else {
            return Ok(());
        };

        let sa_str = std::str::from_utf8(sa_raw).map_err(|_| Error::InvalidSaTag {
            record: record_index,
            reason: "SA:Z payload is not valid UTF-8",
        })?;
        if sa_str.is_empty() || !sa_str.ends_with(';') {
            return Err(Error::InvalidSaTag {
                record: record_index,
                reason: "SA:Z payload must be non-empty and semicolon-terminated",
            });
        }

        // Validate primary effective CIGAR (including SAMv1 §4.2.2 CG:B,I long CIGARs).
        let primary_cigar = rec.effective_cigar_ops().map_err(Error::BamIo)?;
        let primary_metrics = summarize_bam_cigar(primary_cigar)?;
        let primary_strand = if rec.is_reverse() {
            Strand::Minus
        } else {
            Strand::Plus
        };

        self.segments_buf.clear();
        if let Some(seg) = AlignedSegment::from_metrics(
            rec.ref_id() as usize,
            rec.pos() as u64,
            primary_strand,
            rec.mapq(),
            primary_metrics,
            &self.config,
        )? {
            self.segments_buf.push(seg);
        }

        // Parse and validate every semicolon-delimited SA:Z entry: rname,pos,strand,CIGAR,mapQ,NM;
        let trimmed = &sa_str[..sa_str.len() - 1];
        let mut entry_count = 0usize;
        for entry in trimmed.split(';') {
            if entry.is_empty() {
                return Err(Error::InvalidSaTag {
                    record: record_index,
                    reason: "empty entry in SA:Z list",
                });
            }
            entry_count += 1;
            let mut parts = entry.split(',');
            let rname = parts.next().ok_or(Error::InvalidSaTag {
                record: record_index,
                reason: "missing rname field",
            })?;
            let pos_str = parts.next().ok_or(Error::InvalidSaTag {
                record: record_index,
                reason: "missing pos field",
            })?;
            let strand_str = parts.next().ok_or(Error::InvalidSaTag {
                record: record_index,
                reason: "missing strand field",
            })?;
            let cigar_str = parts.next().ok_or(Error::InvalidSaTag {
                record: record_index,
                reason: "missing CIGAR field",
            })?;
            let mapq_str = parts.next().ok_or(Error::InvalidSaTag {
                record: record_index,
                reason: "missing mapQ field",
            })?;
            let nm_str = parts.next().ok_or(Error::InvalidSaTag {
                record: record_index,
                reason: "missing NM field",
            })?;
            if parts.next().is_some() {
                return Err(Error::InvalidSaTag {
                    record: record_index,
                    reason: "too many comma-separated fields in SA:Z entry",
                });
            }

            if rname.is_empty() || rname == "*" {
                return Err(Error::InvalidSaTag {
                    record: record_index,
                    reason: "invalid SA:Z rname",
                });
            }
            let &sa_ref_id = self
                .ref_lookup
                .get(rname)
                .ok_or(Error::UnknownSaReference {
                    record: record_index,
                })?;

            let pos_1based = pos_str.parse::<u64>().map_err(|_| Error::InvalidSaTag {
                record: record_index,
                reason: "invalid SA:Z pos integer",
            })?;
            if pos_1based == 0 {
                return Err(Error::InvalidSaTag {
                    record: record_index,
                    reason: "SA:Z pos must be >= 1",
                });
            }

            let sa_strand = match strand_str {
                "+" => Strand::Plus,
                "-" => Strand::Minus,
                _ => {
                    return Err(Error::InvalidSaTag {
                        record: record_index,
                        reason: "SA:Z strand must be `+` or `-`",
                    });
                }
            };

            let sa_metrics = parse_sa_cigar(cigar_str.as_bytes(), record_index)?;

            let sa_mapq = mapq_str.parse::<u8>().map_err(|_| Error::InvalidSaTag {
                record: record_index,
                reason: "invalid SA:Z mapQ integer (expected 0..=255)",
            })?;

            let _nm = nm_str.parse::<u64>().map_err(|_| Error::InvalidSaTag {
                record: record_index,
                reason: "invalid SA:Z NM integer",
            })?;

            if let Some(seg) = AlignedSegment::from_metrics(
                sa_ref_id,
                pos_1based - 1,
                sa_strand,
                sa_mapq,
                sa_metrics,
                &self.config,
            )? {
                self.segments_buf.push(seg);
            }
        }

        if entry_count == 0 {
            return Err(Error::InvalidSaTag {
                record: record_index,
                reason: "SA:Z tag has zero entries",
            });
        }

        self.chimeric_reads = self.chimeric_reads.checked_add(1).ok_or(Error::Overflow)?;

        if self.segments_buf.len() < 2 {
            return Ok(());
        }

        let ref_names = &self.ref_names;
        self.segments_buf.sort_by(|a, b| {
            a.q_start
                .cmp(&b.q_start)
                .then_with(|| a.q_end.cmp(&b.q_end))
                .then_with(|| {
                    ref_names[a.ref_id]
                        .as_bytes()
                        .cmp(ref_names[b.ref_id].as_bytes())
                })
                .then_with(|| a.ref_start.cmp(&b.ref_start))
                .then_with(|| a.strand.cmp(&b.strand))
        });

        for idx in 0..self.segments_buf.len() - 1 {
            let a = &self.segments_buf[idx];
            let b = &self.segments_buf[idx + 1];
            if !(a.q_start < b.q_start && a.q_end < b.q_end) {
                continue;
            }

            let bp_a = match a.strand {
                Strand::Plus => a.ref_end,
                Strand::Minus => a.ref_start,
            };
            let bp_b = match b.strand {
                Strand::Plus => b.ref_start,
                Strand::Minus => b.ref_end,
            };

            let chrom_a = &self.ref_names[a.ref_id];
            let chrom_b = &self.ref_names[b.ref_id];

            let (c5, s5, bp5, mapq5, aln5, c3, s3, bp3, mapq3, aln3, is_rev) =
                if self.config.canonicalize_orientation {
                    let rev_s5 = b.strand.flip();
                    let rev_s3 = a.strand.flip();
                    let fwd_key = (
                        chrom_a.as_bytes(),
                        bp_a,
                        a.strand,
                        chrom_b.as_bytes(),
                        bp_b,
                        b.strand,
                    );
                    let rev_key = (
                        chrom_b.as_bytes(),
                        bp_b,
                        rev_s5,
                        chrom_a.as_bytes(),
                        bp_a,
                        rev_s3,
                    );
                    if rev_key < fwd_key {
                        (
                            chrom_b.clone(),
                            rev_s5,
                            bp_b,
                            b.mapq,
                            b.aligned_bases,
                            chrom_a.clone(),
                            rev_s3,
                            bp_a,
                            a.mapq,
                            a.aligned_bases,
                            true,
                        )
                    } else {
                        (
                            chrom_a.clone(),
                            a.strand,
                            bp_a,
                            a.mapq,
                            a.aligned_bases,
                            chrom_b.clone(),
                            b.strand,
                            bp_b,
                            b.mapq,
                            b.aligned_bases,
                            false,
                        )
                    }
                } else {
                    (
                        chrom_a.clone(),
                        a.strand,
                        bp_a,
                        a.mapq,
                        a.aligned_bases,
                        chrom_b.clone(),
                        b.strand,
                        bp_b,
                        b.mapq,
                        b.aligned_bases,
                        false,
                    )
                };

            self.junctions_observed = self
                .junctions_observed
                .checked_add(1)
                .ok_or(Error::Overflow)?;

            let gkey = GroupKey {
                chrom_5p: c5,
                strand_5p: s5,
                chrom_3p: c3,
                strand_3p: s3,
            };
            let points = self.groups.entry(gkey).or_default();
            if !points.contains_key(&(bp5, bp3)) {
                if self.unique_breakpoints >= self.limits.max_unique_breakpoints {
                    return Err(Error::TooManyBreakpoints {
                        limit: self.limits.max_unique_breakpoints,
                    });
                }
                self.unique_breakpoints += 1;
            }
            let st = points.entry((bp5, bp3)).or_default();
            st.count = st.count.checked_add(1).ok_or(Error::Overflow)?;
            if is_rev {
                st.reverse_count = st.reverse_count.checked_add(1).ok_or(Error::Overflow)?;
            } else {
                st.forward_count = st.forward_count.checked_add(1).ok_or(Error::Overflow)?;
            }
            st.mapq_5p_sum = st
                .mapq_5p_sum
                .checked_add(u128::from(mapq5))
                .ok_or(Error::Overflow)?;
            st.mapq_3p_sum = st
                .mapq_3p_sum
                .checked_add(u128::from(mapq3))
                .ok_or(Error::Overflow)?;
            st.aligned_5p_sum = st
                .aligned_5p_sum
                .checked_add(u128::from(aln5))
                .ok_or(Error::Overflow)?;
            st.aligned_3p_sum = st
                .aligned_3p_sum
                .checked_add(u128::from(aln3))
                .ok_or(Error::Overflow)?;
        }

        Ok(())
    }

    fn finish(self, bgzf_eof_present: bool) -> Result<ChimericReport, Error> {
        let mut candidates: Vec<FusionCandidate> = Vec::new();
        let dist = self.config.cluster_distance;

        for (gkey, point_map) in self.groups {
            let pts: Vec<((u64, u64), PointStats)> = point_map.into_iter().collect();
            let m = pts.len();
            if m == 0 {
                continue;
            }

            // Exact connected components under L_inf((bp5p, bp3p)) <= cluster_distance.
            // Because `pts` is sorted ascending by `bp5p`, break inner scan once `bp5p[j] - bp5p[i] > dist`.
            let mut parent: Vec<usize> = (0..m).collect();
            for (i, &((x_i, y_i), _)) in pts.iter().enumerate() {
                for (j, &((x_j, y_j), _)) in pts.iter().enumerate().skip(i + 1) {
                    if x_j - x_i > dist {
                        break;
                    }
                    if y_j.abs_diff(y_i) <= dist {
                        dsu_union(&mut parent, i, j);
                    }
                }
            }

            let mut comps: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            for i in 0..m {
                let root = dsu_find(&mut parent, i);
                comps.entry(root).or_default().push(i);
            }

            for member_indices in comps.into_values() {
                let mut total_reads = 0u64;
                let mut fwd_reads = 0u64;
                let mut rev_reads = 0u64;
                let mut mapq5_sum = 0u128;
                let mut mapq3_sum = 0u128;
                let mut aln5_sum = 0u128;
                let mut aln3_sum = 0u128;
                let mut bp5_min = u64::MAX;
                let mut bp5_max = 0u64;
                let mut bp3_min = u64::MAX;
                let mut bp3_max = 0u64;

                let mut bp5_weights: Vec<(u64, u64)> = Vec::with_capacity(member_indices.len());
                let mut bp3_weights: Vec<(u64, u64)> = Vec::with_capacity(member_indices.len());

                for &idx in &member_indices {
                    let ((bp5, bp3), st) = pts[idx];
                    total_reads = total_reads.checked_add(st.count).ok_or(Error::Overflow)?;
                    fwd_reads = fwd_reads
                        .checked_add(st.forward_count)
                        .ok_or(Error::Overflow)?;
                    rev_reads = rev_reads
                        .checked_add(st.reverse_count)
                        .ok_or(Error::Overflow)?;
                    mapq5_sum = mapq5_sum
                        .checked_add(st.mapq_5p_sum)
                        .ok_or(Error::Overflow)?;
                    mapq3_sum = mapq3_sum
                        .checked_add(st.mapq_3p_sum)
                        .ok_or(Error::Overflow)?;
                    aln5_sum = aln5_sum
                        .checked_add(st.aligned_5p_sum)
                        .ok_or(Error::Overflow)?;
                    aln3_sum = aln3_sum
                        .checked_add(st.aligned_3p_sum)
                        .ok_or(Error::Overflow)?;
                    bp5_min = bp5_min.min(bp5);
                    bp5_max = bp5_max.max(bp5);
                    bp3_min = bp3_min.min(bp3);
                    bp3_max = bp3_max.max(bp3);
                    bp5_weights.push((bp5, st.count));
                    bp3_weights.push((bp3, st.count));
                }

                if total_reads < self.config.min_supporting_reads {
                    continue;
                }

                let bp_5p = weighted_lower_median(&mut bp5_weights, total_reads);
                let bp_3p = weighted_lower_median(&mut bp3_weights, total_reads);

                let gene_5p = self
                    .genes
                    .annotate_5p(&gkey.chrom_5p, gkey.strand_5p, bp_5p);
                let gene_3p = self
                    .genes
                    .annotate_3p(&gkey.chrom_3p, gkey.strand_3p, bp_3p);

                let same_chrom = gkey.chrom_5p == gkey.chrom_3p;
                let same_gene = same_chrom && gene_5p.is_some() && gene_5p == gene_3p;

                let event_type = if !same_chrom {
                    if gene_5p.is_some() && gene_3p.is_some() {
                        EventType::InterchromosomalFusion
                    } else {
                        EventType::InterchromosomalChimera
                    }
                } else if same_gene {
                    if !self.config.allow_same_gene_itd {
                        continue;
                    }
                    EventType::SameGeneItd
                } else {
                    if bp_5p.abs_diff(bp_3p) < self.config.min_intrachrom_distance {
                        continue;
                    }
                    if gene_5p.is_some() && gene_3p.is_some() {
                        EventType::IntrachromosomalFusion
                    } else {
                        EventType::IntrachromosomalChimera
                    }
                };

                let fusion_name = match (&gene_5p, &gene_3p) {
                    (Some(g5), Some(g3)) => Some(format!("{g5}::{g3}")),
                    _ => None,
                };

                let mean_mapq_5p =
                    format_fixed6_ratio(mapq5_sum, total_reads).ok_or(Error::Overflow)?;
                let mean_mapq_3p =
                    format_fixed6_ratio(mapq3_sum, total_reads).ok_or(Error::Overflow)?;
                let mean_aligned_bases_5p =
                    format_fixed6_ratio(aln5_sum, total_reads).ok_or(Error::Overflow)?;
                let mean_aligned_bases_3p =
                    format_fixed6_ratio(aln3_sum, total_reads).ok_or(Error::Overflow)?;

                candidates.push(FusionCandidate {
                    chrom_5p: gkey.chrom_5p.clone(),
                    bp_5p,
                    bp_5p_min: bp5_min,
                    bp_5p_max: bp5_max,
                    strand_5p: gkey.strand_5p,
                    gene_5p,
                    chrom_3p: gkey.chrom_3p.clone(),
                    bp_3p,
                    bp_3p_min: bp3_min,
                    bp_3p_max: bp3_max,
                    strand_3p: gkey.strand_3p,
                    gene_3p,
                    fusion_name,
                    event_type,
                    supporting_reads: total_reads,
                    forward_reads: fwd_reads,
                    reverse_reads: rev_reads,
                    mean_mapq_5p,
                    mean_mapq_3p,
                    mean_aligned_bases_5p,
                    mean_aligned_bases_3p,
                });
            }
        }

        candidates.sort_by(|a, b| {
            b.supporting_reads
                .cmp(&a.supporting_reads)
                .then_with(|| a.chrom_5p.as_bytes().cmp(b.chrom_5p.as_bytes()))
                .then_with(|| a.bp_5p.cmp(&b.bp_5p))
                .then_with(|| a.strand_5p.cmp(&b.strand_5p))
                .then_with(|| a.chrom_3p.as_bytes().cmp(b.chrom_3p.as_bytes()))
                .then_with(|| a.bp_3p.cmp(&b.bp_3p))
                .then_with(|| a.strand_3p.cmp(&b.strand_3p))
        });

        let candidate_count = candidates.len() as u64;
        Ok(ChimericReport {
            bgzf_eof_present,
            gene_count: self.genes.gene_count,
            records_scanned: self.records_scanned,
            eligible_records: self.eligible_records,
            chimeric_reads: self.chimeric_reads,
            junctions_observed: self.junctions_observed,
            candidate_count,
            candidates,
        })
    }
}

fn dsu_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn dsu_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = dsu_find(parent, a);
    let rb = dsu_find(parent, b);
    if ra != rb {
        if ra < rb {
            parent[rb] = ra;
        } else {
            parent[ra] = rb;
        }
    }
}

fn weighted_lower_median(weights: &mut [(u64, u64)], total: u64) -> u64 {
    weights.sort_unstable_by_key(|&(v, _)| v);
    let target_rank = (total - 1) / 2;
    let mut acc = 0u64;
    for &(val, w) in weights.iter() {
        acc += w;
        if acc > target_rank {
            return val;
        }
    }
    weights.last().map(|&(v, _)| v).unwrap_or(0)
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

enum StreamPhase {
    ReceivingGenes {
        config: Config,
        limits: Limits,
        decoder: Box<PushBedDecoder>,
        by_chrom: HashMap<String, Vec<GeneInterval>>,
        chrom_order: Vec<String>,
        gene_count: u64,
    },
    StreamingAlignments {
        decoder: Box<PushBamDecoder>,
        acc: ChimericAccumulator,
    },
    AlignmentsEnded {
        acc: ChimericAccumulator,
        bgzf_eof_present: bool,
    },
    Poisoned,
}

/// Push-based incremental `moonwater.bam-chimeric` session (`ADR-0013` / `moonwater-stream-v1`).
///
/// Ingests port `genes` (plain-text BED3+) incrementally via [`PushBedDecoder`],
/// indexes gene intervals on [`Self::end_genes`], then streams port `alignments`
/// (BGZF/gzip BAM) record-by-record via [`PushBamDecoder`], sharing 100% of parsing,
/// clustering, and canonical JSON logic with [`extract_chimeric`].
pub struct BamChimericStream {
    phase: StreamPhase,
}

impl BamChimericStream {
    /// Create a new push-streaming chimeric extraction session after validating `config`.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let decoder = Box::new(PushBedDecoder::with_limits(limits.to_bedio()));
        Ok(Self {
            phase: StreamPhase::ReceivingGenes {
                config,
                limits,
                decoder,
                by_chrom: HashMap::new(),
                chrom_order: Vec::new(),
                gene_count: 0,
            },
        })
    }

    /// Push a chunk of plain-text BED3+ bytes to port `genes`.
    pub fn push_genes(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let res = match &mut self.phase {
            StreamPhase::ReceivingGenes {
                decoder,
                by_chrom,
                chrom_order,
                gene_count,
                ..
            } => decoder
                .push(chunk, &mut |rec, raw_line, line_no, rec_idx| {
                    let chrom = rec.chrom.clone();
                    let name = match extra_fields_from_line(raw_line) {
                        Some(extra) => {
                            let first = extra.split(|&b| b == b'\t').next().unwrap_or(&[]);
                            let s =
                                std::str::from_utf8(first).map_err(|_| Error::InvalidGeneName {
                                    line: line_no,
                                    record: rec_idx + 1,
                                })?;
                            if s.is_empty() || s == "." {
                                None
                            } else {
                                Some(s.to_string())
                            }
                        }
                        None => None,
                    };
                    if !by_chrom.contains_key(&chrom) {
                        chrom_order.push(chrom.clone());
                    }
                    by_chrom.entry(chrom).or_default().push(GeneInterval {
                        start: rec.start,
                        end: rec.end,
                        subtree_max_end: 0,
                        name,
                    });
                    *gene_count = gene_count.checked_add(1).ok_or(Error::Overflow)?;
                    Ok(())
                })
                .map_err(|e| match e {
                    PushBedError::Decode(be) => Error::BedIo(be),
                    PushBedError::Callback(ce) => ce,
                }),
            StreamPhase::Poisoned => {
                return Err(Error::InvalidConfig(
                    "bam-chimeric stream has already failed".to_string(),
                ));
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "cannot push port `genes` after genes EOF".to_string(),
                ));
            }
        };
        if res.is_err() {
            self.phase = StreamPhase::Poisoned;
        }
        res
    }

    /// Signal EOF on port `genes`, finalize and index BED3+ gene intervals, and
    /// initialize the BAM push decoder.
    pub fn end_genes(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, StreamPhase::Poisoned);
        match phase {
            StreamPhase::ReceivingGenes {
                config,
                limits,
                mut decoder,
                mut by_chrom,
                mut chrom_order,
                mut gene_count,
            } => {
                decoder
                    .finish(&mut |rec, raw_line, line_no, rec_idx| {
                        let chrom = rec.chrom.clone();
                        let name = match extra_fields_from_line(raw_line) {
                            Some(extra) => {
                                let first = extra.split(|&b| b == b'\t').next().unwrap_or(&[]);
                                let s = std::str::from_utf8(first).map_err(|_| {
                                    Error::InvalidGeneName {
                                        line: line_no,
                                        record: rec_idx + 1,
                                    }
                                })?;
                                if s.is_empty() || s == "." {
                                    None
                                } else {
                                    Some(s.to_string())
                                }
                            }
                            None => None,
                        };
                        if !by_chrom.contains_key(&chrom) {
                            chrom_order.push(chrom.clone());
                        }
                        by_chrom.entry(chrom).or_default().push(GeneInterval {
                            start: rec.start,
                            end: rec.end,
                            subtree_max_end: 0,
                            name,
                        });
                        gene_count = gene_count.checked_add(1).ok_or(Error::Overflow)?;
                        Ok(())
                    })
                    .map_err(|e| match e {
                        PushBedError::Decode(be) => Error::BedIo(be),
                        PushBedError::Callback(ce) => ce,
                    })?;
                for entries in by_chrom.values_mut() {
                    entries.sort_unstable_by_key(|e| (e.start, e.end));
                    build_gene_tree(entries);
                }
                let genes = GeneIndex {
                    gene_count,
                    by_chrom,
                    chrom_order,
                };
                let bam_decoder = Box::new(PushBamDecoder::with_require_bgzf_eof(
                    limits.to_bamio(),
                    config.require_bgzf_eof,
                ));
                let acc = ChimericAccumulator::new(config, limits, genes);
                self.phase = StreamPhase::StreamingAlignments {
                    decoder: bam_decoder,
                    acc,
                };
                Ok(())
            }
            StreamPhase::Poisoned => Err(Error::InvalidConfig(
                "bam-chimeric stream has already failed".to_string(),
            )),
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `genes` has already reached EOF".to_string(),
                ))
            }
        }
    }

    /// Push a chunk of compressed BAM bytes to port `alignments`.
    pub fn push_alignments(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let StreamPhase::StreamingAlignments { decoder, acc } = &mut self.phase else {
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

    /// Signal EOF on port `alignments`, validate BGZF EOF framing, and prepare final report.
    pub fn end_alignments(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, StreamPhase::Poisoned);
        match phase {
            StreamPhase::StreamingAlignments {
                mut decoder,
                mut acc,
            } => {
                let (header, bgzf_eof_present) = decoder
                    .finish(&mut |header, rec| acc.observe_record(header, rec))
                    .map_err(map_push_error)?;
                if !acc.is_header_initialized() {
                    acc.init_bam_header(&header)?;
                }
                self.phase = StreamPhase::AlignmentsEnded {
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

    /// Finalize clustering and emit the complete [`ChimericReport`].
    pub fn finish(self) -> Result<ChimericReport, Error> {
        match self.phase {
            StreamPhase::AlignmentsEnded {
                acc,
                bgzf_eof_present,
            } => acc.finish(bgzf_eof_present),
            _ => Err(Error::InvalidConfig(
                "cannot finish bam-chimeric stream before both `genes` and `alignments` reach EOF"
                    .to_string(),
            )),
        }
    }
}

/// Extract, cluster, and annotate chimeric split-read breakpoints from a BGZF/gzip-compressed
/// SAMv1 §4.2 BAM stream (`alignments`) and plain-text BED3+ gene intervals (`genes_reader`).
pub fn extract_chimeric<RB: Read, RG: BufRead>(
    alignments: RB,
    genes_reader: RG,
    config: &Config,
    limits: &Limits,
) -> Result<ChimericReport, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    let genes = GeneIndex::parse(genes_reader, limits)?;
    let mut bam_reader = BamReader::new(alignments, limits.to_bamio()).map_err(Error::BamIo)?;
    let header = bam_reader.header().clone();

    let mut acc = ChimericAccumulator::new(config.clone(), *limits, genes);
    acc.init_bam_header(&header)?;

    let mut rec = BamRecordBuf::new();
    while bam_reader.next_record(&mut rec).map_err(Error::BamIo)? {
        acc.observe_record(&header, &rec)?;
    }

    let bgzf_eof_present = bam_reader
        .finish(config.require_bgzf_eof)
        .map_err(Error::BamIo)?;

    acc.finish(bgzf_eof_present)
}

/// Parse strict scientific configuration JSON for `moonwater.bam-chimeric` v1.0.0.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let mut parser = JsonParser::new(text.as_bytes());
    parser.skip_ws();
    parser.expect_byte(b'{', "config must be a JSON object")?;
    parser.skip_ws();

    let mut config = Config::default();
    let mut seen_min_mapq = false;
    let mut seen_min_aligned = false;
    let mut seen_min_clip = false;
    let mut seen_cluster_dist = false;
    let mut seen_min_reads = false;
    let mut seen_min_intra = false;
    let mut seen_same_gene_itd = false;
    let mut seen_canon_orient = false;
    let mut seen_primary_only = false;
    let mut seen_chrom_mismatch = false;
    let mut seen_require_eof = false;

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
                "minAlignedBases" => {
                    if seen_min_aligned {
                        return Err(Error::InvalidConfig(
                            "duplicate key `minAlignedBases`".to_string(),
                        ));
                    }
                    seen_min_aligned = true;
                    config.min_aligned_bases = parser.parse_u64("minAlignedBases")?;
                }
                "minClipBases" => {
                    if seen_min_clip {
                        return Err(Error::InvalidConfig(
                            "duplicate key `minClipBases`".to_string(),
                        ));
                    }
                    seen_min_clip = true;
                    config.min_clip_bases = parser.parse_u64("minClipBases")?;
                }
                "clusterDistance" => {
                    if seen_cluster_dist {
                        return Err(Error::InvalidConfig(
                            "duplicate key `clusterDistance`".to_string(),
                        ));
                    }
                    seen_cluster_dist = true;
                    config.cluster_distance = parser.parse_u64("clusterDistance")?;
                }
                "minSupportingReads" => {
                    if seen_min_reads {
                        return Err(Error::InvalidConfig(
                            "duplicate key `minSupportingReads`".to_string(),
                        ));
                    }
                    seen_min_reads = true;
                    config.min_supporting_reads = parser.parse_u64("minSupportingReads")?;
                }
                "minIntrachromDistance" => {
                    if seen_min_intra {
                        return Err(Error::InvalidConfig(
                            "duplicate key `minIntrachromDistance`".to_string(),
                        ));
                    }
                    seen_min_intra = true;
                    config.min_intrachrom_distance = parser.parse_u64("minIntrachromDistance")?;
                }
                "allowSameGeneItd" => {
                    if seen_same_gene_itd {
                        return Err(Error::InvalidConfig(
                            "duplicate key `allowSameGeneItd`".to_string(),
                        ));
                    }
                    seen_same_gene_itd = true;
                    config.allow_same_gene_itd = parser.parse_bool("allowSameGeneItd")?;
                }
                "canonicalizeOrientation" => {
                    if seen_canon_orient {
                        return Err(Error::InvalidConfig(
                            "duplicate key `canonicalizeOrientation`".to_string(),
                        ));
                    }
                    seen_canon_orient = true;
                    config.canonicalize_orientation =
                        parser.parse_bool("canonicalizeOrientation")?;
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
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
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

    fn expect_byte(&mut self, expected: u8, msg: &str) -> Result<(), Error> {
        if self.peek() == Some(expected) {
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
                "`{field}` must be a JSON boolean"
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'0') {
            self.pos += 1;
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` must not have leading zeros"
                )));
            }
        } else {
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a non-negative integer"
            )));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an exact integer (not floating-point)"
            )));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig(format!("invalid integer for `{field}`")))?;
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("`{field}` integer out of range")))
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
                    if self.pos >= self.bytes.len() {
                        return Err(Error::InvalidConfig(
                            "unterminated escape in JSON string".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err(Error::InvalidConfig(
                                    "truncated \\uXXXX escape".to_string(),
                                ));
                            }
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| {
                                    Error::InvalidConfig("invalid \\uXXXX escape".to_string())
                                })?;
                            let code = u16::from_str_radix(hex, 16).map_err(|_| {
                                Error::InvalidConfig("invalid \\uXXXX hex digits".to_string())
                            })?;
                            self.pos += 4;
                            let ch = char::from_u32(u32::from(code)).ok_or_else(|| {
                                Error::InvalidConfig("unsupported surrogate escape".to_string())
                            })?;
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "invalid escape sequence in JSON string".to_string(),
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
                    let ch_start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[ch_start..]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                    })?;
                    let ch = rest.chars().next().unwrap();
                    self.pos = ch_start + ch.len_utf8();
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
    use moonwater_bamio::{BamRecordWriteRef, BamWriter};

    fn make_cigar_word(op: CigarOp, len: u32) -> u32 {
        (len << 4) | op.code()
    }

    fn make_sa_aux(sa: &str) -> Vec<u8> {
        let mut aux = Vec::with_capacity(3 + sa.len() + 1);
        aux.extend_from_slice(b"SAZ");
        aux.extend_from_slice(sa.as_bytes());
        aux.push(0);
        aux
    }

    fn build_bam(refs: &[(&str, u32)], records: &[TestRec]) -> Vec<u8> {
        let mut header_text = String::from("@HD\tVN:1.6\tSO:coordinate\n");
        for &(name, len) in refs {
            let _ = writeln!(header_text, "@SQ\tSN:{name}\tLN:{len}");
        }
        let ref_seqs: Vec<moonwater_bamio::ReferenceSeq> = refs
            .iter()
            .map(|&(name, len)| moonwater_bamio::ReferenceSeq {
                name: name.to_string(),
                length: len,
            })
            .collect();
        let mut out = Vec::new();
        let mut writer = BamWriter::new(&mut out, header_text.as_bytes(), &ref_seqs, 6).unwrap();
        for r in records {
            let l_seq = 150u32;
            let seq_packed = vec![0x11u8; (l_seq as usize).div_ceil(2)];
            let qual = vec![30u8; l_seq as usize];
            let aux = r.sa.as_deref().map(make_sa_aux).unwrap_or_default();
            let rec_ref = BamRecordWriteRef {
                ref_id: r.ref_id,
                pos: r.pos,
                mapq: r.mapq,
                bin: 4680,
                flag: r.flag,
                l_seq,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: r.qname.as_bytes(),
                cigar: &r.cigar,
                seq_packed: &seq_packed,
                qual: &qual,
                aux: &aux,
            };
            writer.write_record_parts(&rec_ref).unwrap();
        }
        writer.finish().unwrap();
        out
    }

    struct TestRec {
        qname: String,
        ref_id: i32,
        pos: i32,
        flag: u16,
        mapq: u8,
        cigar: Vec<u32>,
        sa: Option<String>,
    }

    #[test]
    fn bcr_abl1_forward_and_reverse_complement_collapse_identically() {
        let bam = build_bam(
            &[("chr22", 50_000), ("chr9", 50_000)],
            &[
                // Forward read: BCR chr22:+ [1000,1075) -> ABL1 chr9:+ [2000,2075)
                TestRec {
                    qname: "r1_fwd".into(),
                    ref_id: 0,
                    pos: 1000,
                    flag: 0,
                    mapq: 60,
                    cigar: vec![
                        make_cigar_word(CigarOp::Match, 75),
                        make_cigar_word(CigarOp::SoftClip, 75),
                    ],
                    sa: Some("chr9,2001,+,75S75M,60,0;".into()),
                },
                // Reverse-complement read of the exact same fusion molecule!
                TestRec {
                    qname: "r2_rev".into(),
                    ref_id: 1,
                    pos: 2000,
                    flag: moonwater_bamio::FLAG_REVERSE,
                    mapq: 50,
                    cigar: vec![
                        make_cigar_word(CigarOp::SoftClip, 75),
                        make_cigar_word(CigarOp::Match, 75),
                    ],
                    sa: Some("chr22,1001,-,75M75S,55,1;".into()),
                },
                // Supplementary record of r1_fwd (must be ignored under primaryOnly=true!)
                TestRec {
                    qname: "r1_fwd".into(),
                    ref_id: 1,
                    pos: 2000,
                    flag: FLAG_SUPPLEMENTARY,
                    mapq: 60,
                    cigar: vec![
                        make_cigar_word(CigarOp::SoftClip, 75),
                        make_cigar_word(CigarOp::Match, 75),
                    ],
                    sa: Some("chr22,1001,+,75M75S,60,0;".into()),
                },
            ],
        );
        let genes = b"chr22\t900\t1200\tBCR\t0\t+\nchr9\t1900\t2200\tABL1\t0\t+\n";
        let report = extract_chimeric(
            bam.as_slice(),
            genes.as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();

        assert!(report.bgzf_eof_present);
        assert_eq!(report.records_scanned, 3);
        assert_eq!(report.eligible_records, 2);
        assert_eq!(report.chimeric_reads, 2);
        assert_eq!(report.candidate_count, 1);

        let c = &report.candidates[0];
        assert_eq!(c.chrom_5p, "chr22");
        assert_eq!(c.bp_5p, 1075);
        assert_eq!(c.strand_5p, Strand::Plus);
        assert_eq!(c.gene_5p.as_deref(), Some("BCR"));
        assert_eq!(c.chrom_3p, "chr9");
        assert_eq!(c.bp_3p, 2000);
        assert_eq!(c.strand_3p, Strand::Plus);
        assert_eq!(c.gene_3p.as_deref(), Some("ABL1"));
        assert_eq!(c.fusion_name.as_deref(), Some("BCR::ABL1"));
        assert_eq!(c.event_type, EventType::InterchromosomalFusion);
        assert_eq!(c.supporting_reads, 2);
        assert_eq!(c.forward_reads, 1);
        assert_eq!(c.reverse_reads, 1);
        assert_eq!(c.mean_mapq_5p, "57.500000"); // (60 + 55) / 2
        assert_eq!(c.mean_mapq_3p, "55.000000"); // (60 + 50) / 2
    }

    #[test]
    fn eml4_alk_inversion_and_flt3_itd_classified_correctly() {
        let bam = build_bam(
            &[("chr2", 100_000), ("chr13", 100_000)],
            &[
                // EML4::ALK inversion on chr2 (+ joined to -)
                TestRec {
                    qname: "inv1".into(),
                    ref_id: 0,
                    pos: 1000,
                    flag: 0,
                    mapq: 60,
                    cigar: vec![
                        make_cigar_word(CigarOp::Match, 75),
                        make_cigar_word(CigarOp::SoftClip, 75),
                    ],
                    sa: Some("chr2,50001,-,75M75S,60,0;".into()),
                },
                TestRec {
                    qname: "inv2".into(),
                    ref_id: 0,
                    pos: 1002,
                    flag: 0,
                    mapq: 60,
                    cigar: vec![
                        make_cigar_word(CigarOp::Match, 75),
                        make_cigar_word(CigarOp::SoftClip, 75),
                    ],
                    sa: Some("chr2,50003,-,75M75S,60,0;".into()),
                },
                // FLT3-ITD: short 120 bp tandem duplication inside FLT3 on chr13
                TestRec {
                    qname: "itd1".into(),
                    ref_id: 1,
                    pos: 5100,
                    flag: 0,
                    mapq: 60,
                    cigar: vec![
                        make_cigar_word(CigarOp::Match, 75),
                        make_cigar_word(CigarOp::SoftClip, 75),
                    ],
                    sa: Some("chr13,5056,+,75S75M,60,0;".into()),
                },
                TestRec {
                    qname: "itd2".into(),
                    ref_id: 1,
                    pos: 5100,
                    flag: 0,
                    mapq: 60,
                    cigar: vec![
                        make_cigar_word(CigarOp::Match, 75),
                        make_cigar_word(CigarOp::SoftClip, 75),
                    ],
                    sa: Some("chr13,5056,+,75S75M,60,0;".into()),
                },
            ],
        );
        let genes = b"chr2\t900\t2000\tEML4\nchr2\t49000\t52000\tALK\nchr13\t5000\t6000\tFLT3\n";
        let report = extract_chimeric(
            bam.as_slice(),
            genes.as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();

        assert_eq!(report.candidate_count, 2);
        let flt3 = report
            .candidates
            .iter()
            .find(|c| c.fusion_name.as_deref() == Some("FLT3::FLT3"))
            .unwrap();
        assert_eq!(flt3.event_type, EventType::SameGeneItd);
        assert_eq!(flt3.supporting_reads, 2);

        let eml4 = report
            .candidates
            .iter()
            .find(|c| c.fusion_name.as_deref() == Some("EML4::ALK"))
            .unwrap();
        assert_eq!(eml4.event_type, EventType::IntrachromosomalFusion);
        assert_eq!(eml4.bp_5p, 1075);
        assert_eq!(eml4.bp_5p_min, 1075);
        assert_eq!(eml4.bp_5p_max, 1077);
        assert_eq!(eml4.bp_3p, 50075);
        assert_eq!(eml4.bp_3p_min, 50075);
        assert_eq!(eml4.bp_3p_max, 50077);

        // Disabling allowSameGeneItd removes FLT3-ITD.
        let cfg_no_itd = Config {
            allow_same_gene_itd: false,
            ..Config::default()
        };
        let report2 = extract_chimeric(
            bam.as_slice(),
            genes.as_slice(),
            &cfg_no_itd,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(report2.candidate_count, 1);
        assert_eq!(
            report2.candidates[0].fusion_name.as_deref(),
            Some("EML4::ALK")
        );
    }

    #[test]
    fn rejects_malformed_sa_and_chrom_mismatch_fail_closed() {
        let bad_bam = build_bam(
            &[("chr1", 10_000)],
            &[TestRec {
                qname: "bad".into(),
                ref_id: 0,
                pos: 100,
                flag: 0,
                mapq: 60,
                cigar: vec![
                    make_cigar_word(CigarOp::Match, 75),
                    make_cigar_word(CigarOp::SoftClip, 75),
                ],
                sa: Some("chr1,100,+,75M75S,60".into()), // missing NM and trailing ;
            }],
        );
        let err = extract_chimeric(
            bad_bam.as_slice(),
            b"".as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.kind_name(), "invalid_sa_tag");

        let ok_bam = build_bam(&[("chr1", 10_000)], &[]);
        let mismatch = extract_chimeric(
            ok_bam.as_slice(),
            b"1\t100\t200\tGENE1\n".as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(mismatch.exit_code(), 2);
        assert_eq!(mismatch.kind_name(), "chrom_naming_mismatch");
    }

    #[test]
    fn parse_config_rejects_unknown_and_invalid_values() {
        assert_eq!(parse_config(b"{}").unwrap(), Config::default());
        assert_eq!(
            parse_config(br#"{"minMapq":30,"allowSameGeneItd":false}"#)
                .unwrap()
                .min_mapq,
            30
        );
        assert!(parse_config(br#"{"unknown":1}"#).is_err());
        assert!(parse_config(br#"{"minAlignedBases":0}"#).is_err());
        assert!(parse_config(br#"{"minSupportingReads":0}"#).is_err());
        assert!(parse_config(br#"{"minMapq":256}"#).is_err());
    }
}
