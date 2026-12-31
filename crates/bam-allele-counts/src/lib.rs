//! Moonwater Microtool: `moonwater.bam-allele-counts`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-allele-counts-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter (Constitution Article 10,
//! ADR-0012 Option 2A reusing `moonwater-bamio` / ADR-0004 `flate2 1.1.11` and
//! internal zero-dependency `moonwater-vcfio`).
//! External dependency (via `moonwater-bamio`): `flate2`
//! (`default-features = false, features = ["rust_backend"]`), pure-Rust DEFLATE
//! via `miniz_oxide` + `crc32fast`, zero C dependencies, portable across native,
//! `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(targets)-bounded-state`; inputs `sites` (materialize-index), `alignments` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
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
//! use moonwater_bam_allele_counts::{compute_allele_counts, Config, Limits, BGZF_EOF_BLOCK};
//!
//! // Minimal valid BGZF-compressed header-only BAM (0 references, 0 records).
//! let mut bam = vec![
//!     0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
//!     0x42, 0x43, 0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80,
//!     0x02, 0x00, 0x7c, 0xb1, 0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
//! ];
//! bam.extend_from_slice(&BGZF_EOF_BLOCK);
//!
//! let vcf: &[u8] = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
//! let summary = compute_allele_counts(bam.as_slice(), vcf, &Config::default(), &Limits::default())?;
//! assert!(summary.bgzf_eof_present);
//! assert_eq!(summary.site_count, 0);
//! assert_eq!(summary.covered_site_count, 0);
//! # Ok::<(), moonwater_bam_allele_counts::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read};

use moonwater_bamio::{
    BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, PushBamDecoder, PushBamError,
    FLAG_DUPLICATE, FLAG_QC_FAIL, FLAG_SECONDARY, FLAG_SUPPLEMENTARY,
};
use moonwater_vcfio::{
    Error as VcfIoError, ErrorKind as VcfIoErrorKind, Limits as VcfIoLimits, PushVcfDecoder,
    PushVcfError, VcfReader, VcfRecord,
};

pub use moonwater_bamio::{
    BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
};

/// Maximum permitted Phred base quality threshold (`0..=93`).
pub const MAX_BASEQ: u8 = 93;

/// Combined SAMv1 exclusion flags when `primaryOnly == true`:
/// secondary (`0x100`), QC-fail (`0x200`), duplicate (`0x400`), supplementary (`0x800`).
/// (Unmapped `0x4` is always excluded regardless of `primaryOnly`.)
const PRIMARY_ONLY_EXCLUDE_MASK: u16 =
    FLAG_SECONDARY | FLAG_QC_FAIL | FLAG_DUPLICATE | FLAG_SUPPLEMENTARY;

/// Policy for non-biallelic-SNP records encountered on port `sites`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NonSnpPolicy {
    /// Fail closed with [`Error::NonSnpSite`] (exit code `2`) on any record that is
    /// not a single-base biallelic `{A,C,G,T}` SNP with `REF != ALT`.
    #[default]
    Reject,
    /// Skip non-biallelic-SNP VCF records and increment `skippedNonSnpCount`.
    Skip,
}

impl NonSnpPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            NonSnpPolicy::Reject => "reject",
            NonSnpPolicy::Skip => "skip",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "reject" => Ok(NonSnpPolicy::Reject),
            "skip" => Ok(NonSnpPolicy::Skip),
            other => Err(Error::InvalidConfig(format!(
                "invalid nonSnpPolicy `{other}` (expected `reject` or `skip`)"
            ))),
        }
    }
}

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// the BAM header dictionary and retained VCF site chromosomes (e.g. `chr1` vs `1`,
/// `chrX` vs `X`, `chrM` vs `MT`/`M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with [`Error::ChromNamingMismatch`] and 0 output bytes when
    /// retained `sites` is non-empty, the BAM header has `>= 1` reference, 0 site
    /// chromosomes match any BAM header reference verbatim, and at least one pair
    /// matches after canonical contig normalization.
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

/// Canonical contig normalization shared with `moonwater.bam-depth` and `moonwater.vcf-*`:
/// ASCII lowercase, strip leading `"chr"` when length > 3, map `"mt"` to `"m"`.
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

/// Explicit scientific configuration for `moonwater.bam-allele-counts` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Minimum mapping quality (`0..=255`, default `0`).
    /// When `min_mapq > 0`, reads with `mapq == 255` (unavailable) or `mapq < min_mapq` are excluded.
    pub min_mapq: u8,
    /// Minimum Phred base quality (`0..=93`, default `0`).
    /// When `min_baseq > 0`, aligned query bases (`M`/`=`/`X`) with quality `0xFF` or `< min_baseq`
    /// are excluded. Deletion operations (`D`) have no query base quality and are always counted in `del`.
    pub min_baseq: u8,
    /// When `true` (default), exclude unmapped (`0x4`), secondary (`0x100`),
    /// QC-fail (`0x200`), duplicate (`0x400`), and supplementary (`0x800`) reads.
    /// Unmapped (`0x4`), `ref_id < 0`, and `pos < 0` records are always excluded.
    pub primary_only: bool,
    /// Policy for non-biallelic-SNP VCF records (`"reject"` default, or `"skip"`).
    pub non_snp_policy: NonSnpPolicy,
    /// Silent chromosome-naming mismatch guardrail policy (default [`ChromMismatchPolicy::Reject`]).
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    /// When `true`, fail closed with `missing_bgzf_eof` if the trailing 28-byte BGZF EOF marker is absent.
    pub require_bgzf_eof: bool,
    /// When `true` (default `false`), emit per-strand forward/reverse counts (`aForward`/`aReverse`,
    /// `cForward`/`cReverse`, `gForward`/`gReverse`, `tForward`/`tReverse`, `refForward`/`refReverse`,
    /// `altForward`/`altReverse`, `altForwardFraction`) on every site (ADR-0018 Phase 3).
    pub include_strand_counts: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_mapq: 0,
            min_baseq: 0,
            primary_only: true,
            non_snp_policy: NonSnpPolicy::Reject,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            require_bgzf_eof: false,
            include_strand_counts: false,
        }
    }
}

impl Config {
    /// Validate invariants on programmatically constructed [`Config`].
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_baseq > MAX_BASEQ {
            return Err(Error::InvalidConfig(format!(
                "`minBaseq` ({}) must be an integer in 0..={MAX_BASEQ}",
                self.min_baseq
            )));
        }
        Ok(())
    }
}

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BAM bytes permitted before failing with `decompressed_too_large`.
    pub max_decompressed_bytes: u64,
    /// Maximum bytes allowed for a single VCF line.
    pub max_line_bytes: usize,
    /// Maximum number of VCF records permitted.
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
            max_line_bytes: VcfIoLimits::DEFAULT_MAX_LINE_BYTES,
            max_records: VcfIoLimits::DEFAULT_MAX_RECORDS,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            threads: moonwater_bamio::DEFAULT_THREADS,
        }
    }
}

impl Limits {
    /// Construct execution limits with explicit decompression and VCF bounds.
    pub const fn new(
        max_decompressed_bytes: u64,
        max_line_bytes: usize,
        max_records: usize,
    ) -> Self {
        Self {
            max_decompressed_bytes,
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

    fn to_vcfio(self) -> VcfIoLimits {
        VcfIoLimits::new(self.max_line_bytes, self.max_records)
    }
}

/// Canonical single DNA base (`A`, `C`, `G`, or `T`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcgtBase {
    A,
    C,
    G,
    T,
}

impl AcgtBase {
    #[inline]
    fn from_single_ascii(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        if bytes.len() != 1 {
            return None;
        }
        match bytes[0].to_ascii_uppercase() {
            b'A' => Some(AcgtBase::A),
            b'C' => Some(AcgtBase::C),
            b'G' => Some(AcgtBase::G),
            b'T' => Some(AcgtBase::T),
            _ => None,
        }
    }

    #[inline]
    const fn as_str(self) -> &'static str {
        match self {
            AcgtBase::A => "A",
            AcgtBase::C => "C",
            AcgtBase::G => "G",
            AcgtBase::T => "T",
        }
    }
}

/// Optional per-strand forward/reverse allele breakdown (`includeStrandCounts = true`, ADR-0018 Phase 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteStrandCounts {
    pub a_forward: u64,
    pub a_reverse: u64,
    pub c_forward: u64,
    pub c_reverse: u64,
    pub g_forward: u64,
    pub g_reverse: u64,
    pub t_forward: u64,
    pub t_reverse: u64,
    pub ref_forward: u64,
    pub ref_reverse: u64,
    pub alt_forward: u64,
    pub alt_reverse: u64,
    pub alt_forward_fraction: Option<String>,
}

/// Exact allele counts and derived exact ratios for one VCF biallelic SNP site
/// (preserved in exact VCF input order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteAlleleCounts {
    pub chrom: String,
    pub pos: u64,
    pub ref_base: String,
    pub alt_base: String,
    pub depth: u64,
    pub a: u64,
    pub c: u64,
    pub g: u64,
    pub t: u64,
    pub n: u64,
    pub del: u64,
    pub ref_count: u64,
    pub alt_count: u64,
    pub other_count: u64,
    pub alt_fraction: Option<String>,
    pub maf: Option<String>,
    pub strand_counts: Option<SiteStrandCounts>,
}

/// Complete exact summary produced by `moonwater.bam-allele-counts` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlleleCountsSummary {
    pub bgzf_eof_present: bool,
    pub site_count: u64,
    pub covered_site_count: u64,
    pub skipped_non_snp_count: u64,
    pub total_evaluated_depth: u64,
    pub sites: Vec<SiteAlleleCounts>,
}

impl AlleleCountsSummary {
    /// Serialize as canonical UTF-8 JSON (lexicographically sorted ASCII keys at every
    /// object level, exact integers/booleans/strings/nulls only, no insignificant
    /// whitespace, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.sites.len() * 256);
        let _ = write!(
            out,
            "{{\"bgzfEofPresent\":{},\"coveredSiteCount\":{},\"siteCount\":{},\"sites\":[",
            self.bgzf_eof_present, self.covered_site_count, self.site_count
        );

        for (idx, site) in self.sites.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            if let Some(sc) = &site.strand_counts {
                let _ = write!(
                    out,
                    "{{\"a\":{},\"aForward\":{},\"aReverse\":{},\"alt\":",
                    site.a, sc.a_forward, sc.a_reverse
                );
                push_json_string(&mut out, &site.alt_base);
                let _ = write!(
                    out,
                    ",\"altCount\":{},\"altForward\":{},\"altForwardFraction\":",
                    site.alt_count, sc.alt_forward
                );
                match &sc.alt_forward_fraction {
                    Some(s) => push_json_string(&mut out, s),
                    None => out.push_str("null"),
                }
                out.push_str(",\"altFraction\":");
                match &site.alt_fraction {
                    Some(s) => push_json_string(&mut out, s),
                    None => out.push_str("null"),
                }
                let _ = write!(
                    out,
                    ",\"altReverse\":{},\"c\":{},\"cForward\":{},\"cReverse\":{},\"chrom\":",
                    sc.alt_reverse, site.c, sc.c_forward, sc.c_reverse
                );
                push_json_string(&mut out, &site.chrom);
                let _ = write!(
                    out,
                    ",\"del\":{},\"depth\":{},\"g\":{},\"gForward\":{},\"gReverse\":{},\"maf\":",
                    site.del, site.depth, site.g, sc.g_forward, sc.g_reverse
                );
                match &site.maf {
                    Some(s) => push_json_string(&mut out, s),
                    None => out.push_str("null"),
                }
                let _ = write!(
                    out,
                    ",\"n\":{},\"otherCount\":{},\"pos\":{},\"ref\":",
                    site.n, site.other_count, site.pos
                );
                push_json_string(&mut out, &site.ref_base);
                let _ = write!(
                    out,
                    ",\"refCount\":{},\"refForward\":{},\"refReverse\":{},\"t\":{},\"tForward\":{},\"tReverse\":{}}}",
                    site.ref_count, sc.ref_forward, sc.ref_reverse, site.t, sc.t_forward, sc.t_reverse
                );
            } else {
                let _ = write!(out, "{{\"a\":{},\"alt\":", site.a);
                push_json_string(&mut out, &site.alt_base);
                let _ = write!(out, ",\"altCount\":{},\"altFraction\":", site.alt_count);
                match &site.alt_fraction {
                    Some(s) => push_json_string(&mut out, s),
                    None => out.push_str("null"),
                }
                let _ = write!(out, ",\"c\":{},\"chrom\":", site.c);
                push_json_string(&mut out, &site.chrom);
                let _ = write!(
                    out,
                    ",\"del\":{},\"depth\":{},\"g\":{},\"maf\":",
                    site.del, site.depth, site.g
                );
                match &site.maf {
                    Some(s) => push_json_string(&mut out, s),
                    None => out.push_str("null"),
                }
                let _ = write!(
                    out,
                    ",\"n\":{},\"otherCount\":{},\"pos\":{},\"ref\":",
                    site.n, site.other_count, site.pos
                );
                push_json_string(&mut out, &site.ref_base);
                let _ = write!(out, ",\"refCount\":{},\"t\":{}}}", site.ref_count, site.t);
            }
        }

        let _ = write!(
            out,
            "],\"skippedNonSnpCount\":{},\"totalEvaluatedDepth\":{}}}",
            self.skipped_non_snp_count, self.total_evaluated_depth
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

/// Structured PHI-safe error returned by `moonwater.bam-allele-counts`.
///
/// Error messages never echo raw BAM read names (`QNAME`), biological sequences (`SEQ`),
/// quality strings (`QUAL`), SAM header lines, auxiliary payloads, or raw VCF sample/INFO/ID payloads.
#[derive(Debug)]
pub enum Error {
    /// Binary BAM parsing, BGZF/gzip decompression, or BAM execution limit error on port `alignments`.
    BamIo(BamError),
    /// Plain-text VCF 4.x parsing or execution limit error on port `sites`.
    VcfIo(VcfIoError),
    /// Non-biallelic-SNP VCF record encountered under [`NonSnpPolicy::Reject`].
    NonSnpSite { line: u64, record: u64 },
    /// BAM header references and retained VCF sites share 0 exact chromosomes while at least one pair
    /// matches after canonical contig normalization under [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        bam_chrom: String,
        site_chrom: String,
    },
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
            Error::VcfIo(err) => vcfio_kind_name(err.kind()),
            Error::NonSnpSite { .. } => "non_snp_site",
            Error::ChromNamingMismatch { .. } => "chrom_naming_mismatch",
            Error::InvalidConfig(_) => "invalid_config",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    /// Optional 1-based line number (for `sites` VCF errors).
    pub fn line(&self) -> Option<u64> {
        match self {
            Error::VcfIo(err) => err.line(),
            Error::NonSnpSite { line, .. } => Some(*line),
            _ => None,
        }
    }

    /// Optional 0-based record index when known.
    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::BamIo(err) => err.record_index(),
            Error::VcfIo(err) => err.record_index(),
            Error::NonSnpSite { record, .. } => Some(*record),
            _ => None,
        }
    }

    /// Optional named input port (`alignments` or `sites`) that originated the error.
    pub const fn port(&self) -> Option<&'static str> {
        match self {
            Error::BamIo(_) => Some("alignments"),
            Error::VcfIo(_) | Error::NonSnpSite { .. } => Some("sites"),
            _ => None,
        }
    }

    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::BamIo(err) => err.is_limit(),
            Error::VcfIo(err) => err.is_limit(),
            Error::Overflow => true,
            Error::NonSnpSite { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }

    /// Contract CLI exit code (`1` = I/O, `2` = invalid input, `3` = invalid config, `4` = limit/overflow).
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::BamIo(err) => err.exit_code(),
            Error::VcfIo(err) => {
                if err.kind() == VcfIoErrorKind::Io {
                    1
                } else if err.is_limit() {
                    4
                } else {
                    2
                }
            }
            Error::InvalidConfig(_) => 3,
            Error::Overflow => 4,
            Error::Io(_) => 1,
            Error::NonSnpSite { .. } | Error::ChromNamingMismatch { .. } => 2,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BamIo(err) => write!(f, "port `alignments`: {err}"),
            Error::VcfIo(err) => write!(f, "port `sites`: {err}"),
            Error::NonSnpSite { line, record } => write!(
                f,
                "port `sites`: VCF record is not a biallelic ACGT SNP (line {line}, record {record}); \
                 set nonSnpPolicy to `skip` to ignore non-SNP sites"
            ),
            Error::ChromNamingMismatch {
                bam_chrom,
                site_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: BAM header and sites share 0 exact chromosomes, \
                 but BAM `{bam_chrom}` and sites `{site_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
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
            Error::VcfIo(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::NonSnpSite { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Overflow => None,
        }
    }
}

fn vcfio_kind_name(kind: VcfIoErrorKind) -> &'static str {
    match kind {
        VcfIoErrorKind::Io => "io_error",
        VcfIoErrorKind::CompressedInput => "compressed_input",
        VcfIoErrorKind::EmptyInput => "empty_input",
        VcfIoErrorKind::MissingFileFormat => "missing_file_format",
        VcfIoErrorKind::MissingHeader => "missing_header",
        VcfIoErrorKind::InvalidHeader => "invalid_header",
        VcfIoErrorKind::EmptyLine => "empty_line",
        VcfIoErrorKind::TooFewFields { .. } => "too_few_fields",
        VcfIoErrorKind::ColumnCountMismatch { .. } => "column_count_mismatch",
        VcfIoErrorKind::InvalidChrom => "invalid_chrom",
        VcfIoErrorKind::InvalidPos => "invalid_pos",
        VcfIoErrorKind::InvalidRef => "invalid_ref",
        VcfIoErrorKind::InvalidAlt => "invalid_alt",
        VcfIoErrorKind::InvalidQual => "invalid_qual",
        VcfIoErrorKind::InvalidId => "invalid_id",
        VcfIoErrorKind::InvalidFilter => "invalid_filter",
        VcfIoErrorKind::InvalidField => "invalid_field",
        VcfIoErrorKind::LineTooLong { .. } => "line_too_long",
        VcfIoErrorKind::TooManyRecords { .. } => "too_many_records",
        VcfIoErrorKind::HeaderTooLarge { .. } => "header_too_large",
        VcfIoErrorKind::AfterError => "after_error",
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

struct SiteSpec {
    chrom: String,
    pos: u64,
    ref_base: AcgtBase,
    alt_base: AcgtBase,
}

#[derive(Debug, Clone, Copy, Default)]
struct SiteCounters {
    a: u64,
    c: u64,
    g: u64,
    t: u64,
    a_fwd: u64,
    c_fwd: u64,
    g_fwd: u64,
    t_fwd: u64,
    n: u64,
    del: u64,
}

impl SiteCounters {
    #[inline]
    fn inc_base(&mut self, base: AcgtBase, is_forward: bool) -> Result<(), Error> {
        let (slot, fwd_slot) = match base {
            AcgtBase::A => (&mut self.a, &mut self.a_fwd),
            AcgtBase::C => (&mut self.c, &mut self.c_fwd),
            AcgtBase::G => (&mut self.g, &mut self.g_fwd),
            AcgtBase::T => (&mut self.t, &mut self.t_fwd),
        };
        *slot = slot.checked_add(1).ok_or(Error::Overflow)?;
        if is_forward {
            *fwd_slot = fwd_slot.checked_add(1).ok_or(Error::Overflow)?;
        }
        Ok(())
    }

    #[inline]
    const fn get_base(&self, base: AcgtBase) -> u64 {
        match base {
            AcgtBase::A => self.a,
            AcgtBase::C => self.c,
            AcgtBase::G => self.g,
            AcgtBase::T => self.t,
        }
    }

    #[inline]
    const fn get_base_forward(&self, base: AcgtBase) -> u64 {
        match base {
            AcgtBase::A => self.a_fwd,
            AcgtBase::C => self.c_fwd,
            AcgtBase::G => self.g_fwd,
            AcgtBase::T => self.t_fwd,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct IndexedSite {
    pos0: u64,
    site_idx: usize,
    ref_base: AcgtBase,
}

fn update_min_mismatch(
    min_mismatch: &mut Option<(String, String)>,
    bam_chrom: &str,
    site_chrom: &str,
) {
    let replace = match min_mismatch {
        None => true,
        Some((cur_bam, cur_site)) => {
            (bam_chrom.as_bytes(), site_chrom.as_bytes())
                < (cur_bam.as_bytes(), cur_site.as_bytes())
        }
    };
    if replace {
        *min_mismatch = Some((bam_chrom.to_string(), site_chrom.to_string()));
    }
}

fn parse_sites<RS: BufRead>(
    sites_reader: RS,
    config: &Config,
    limits: &Limits,
) -> Result<(Vec<SiteSpec>, u64), Error> {
    let mut vcf_reader =
        VcfReader::with_limits(sites_reader, limits.to_vcfio()).map_err(Error::VcfIo)?;
    let mut vcf_rec = VcfRecord::default();
    let mut sites: Vec<SiteSpec> = Vec::new();
    let mut skipped_non_snp_count: u64 = 0;

    while vcf_reader.read_record(&mut vcf_rec).map_err(Error::VcfIo)? {
        let maybe_snp = AcgtBase::from_single_ascii(&vcf_rec.ref_allele)
            .zip(AcgtBase::from_single_ascii(&vcf_rec.alt_raw))
            .filter(|(r, a)| r != a);

        match maybe_snp {
            Some((ref_base, alt_base)) => {
                sites.push(SiteSpec {
                    chrom: vcf_rec.chrom.clone(),
                    pos: vcf_rec.pos,
                    ref_base,
                    alt_base,
                });
            }
            None => match config.non_snp_policy {
                NonSnpPolicy::Reject => {
                    return Err(Error::NonSnpSite {
                        line: vcf_reader.lines_read(),
                        record: vcf_reader.records_read().saturating_sub(1),
                    });
                }
                NonSnpPolicy::Skip => {
                    skipped_non_snp_count = skipped_non_snp_count
                        .checked_add(1)
                        .ok_or(Error::Overflow)?;
                }
            },
        }
    }

    Ok((sites, skipped_non_snp_count))
}

struct IndexedSitesState {
    sites_by_ref: Vec<Vec<IndexedSite>>,
    counters: Vec<SiteCounters>,
}

/// Shared incremental allele-count accumulator used by both [`compute_allele_counts`]
/// and [`BamAlleleCountsStream`].
struct AlleleCountsAccumulator {
    config: Config,
    sites: Vec<SiteSpec>,
    skipped_non_snp_count: u64,
    indexed: Option<IndexedSitesState>,
}

impl AlleleCountsAccumulator {
    fn new(config: Config, sites: Vec<SiteSpec>, skipped_non_snp_count: u64) -> Self {
        Self {
            config,
            sites,
            skipped_non_snp_count,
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

        // Index retained SNP sites per BAM `ref_id` sorted by `(pos0, site_idx)` and enforce `chromMismatchPolicy`.
        let mut sites_by_ref: Vec<Vec<IndexedSite>> = (0..n_ref).map(|_| Vec::new()).collect();
        let mut any_exact_chrom_match = false;

        for (site_idx, site) in self.sites.iter().enumerate() {
            if let Some(&ref_id) = ref_name_to_id.get(site.chrom.as_str()) {
                any_exact_chrom_match = true;
                sites_by_ref[ref_id].push(IndexedSite {
                    pos0: site.pos - 1,
                    site_idx,
                    ref_base: site.ref_base,
                });
            }
        }

        if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
            && !self.sites.is_empty()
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
            for site in &self.sites {
                let norm = normalize_chrom(&site.chrom);
                if let Some(&bam_chrom) = bam_norm_to_min.get(&norm) {
                    update_min_mismatch(&mut min_mismatch, bam_chrom, &site.chrom);
                }
            }
            if let Some((bam_chrom, site_chrom)) = min_mismatch {
                return Err(Error::ChromNamingMismatch {
                    bam_chrom,
                    site_chrom,
                });
            }
        }

        for ref_sites in &mut sites_by_ref {
            if ref_sites.len() > 1 {
                ref_sites.sort_unstable_by_key(|s| (s.pos0, s.site_idx));
            }
        }

        let counters = vec![SiteCounters::default(); self.sites.len()];
        self.indexed = Some(IndexedSitesState {
            sites_by_ref,
            counters,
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
        let indexed = self
            .indexed
            .as_mut()
            .expect("BAM header indexed before record accumulation");
        let ref_sites = &indexed.sites_by_ref[rec.ref_id() as usize];
        if ref_sites.is_empty() {
            return Ok(());
        }

        let mut ref_pos = rec.pos() as u64;
        let mut s_idx = ref_sites.partition_point(|s| s.pos0 < ref_pos);
        if s_idx >= ref_sites.len() {
            return Ok(());
        }

        let mut q_pos: u64 = 0;
        let l_seq = u64::from(rec.l_seq());
        let seq_packed = rec.seq_packed();
        let qual_bytes = rec.qual_bytes();
        let min_baseq = self.config.min_baseq;
        let is_forward = !rec.is_reverse();

        for (op, len) in cigar_ops {
            if len == 0 {
                continue;
            }
            let len_u64 = u64::from(len);
            match op {
                CigarOp::Match | CigarOp::Equal | CigarOp::Diff => {
                    let seg_end = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                    while s_idx < ref_sites.len() && ref_sites[s_idx].pos0 < seg_end {
                        let site = ref_sites[s_idx];
                        let offset = site.pos0 - ref_pos;
                        let qi_u64 = q_pos.checked_add(offset).ok_or(Error::Overflow)?;
                        if qi_u64 < l_seq {
                            let qi = qi_u64 as usize;
                            let baseq = qual_bytes[qi];
                            if min_baseq == 0 || (baseq != 0xFF && baseq >= min_baseq) {
                                let byte = seq_packed[qi >> 1];
                                let nibble = if (qi & 1) == 0 {
                                    byte >> 4
                                } else {
                                    byte & 0x0F
                                };
                                let c = &mut indexed.counters[site.site_idx];
                                match nibble {
                                    1 => c.inc_base(AcgtBase::A, is_forward)?,
                                    2 => c.inc_base(AcgtBase::C, is_forward)?,
                                    4 => c.inc_base(AcgtBase::G, is_forward)?,
                                    8 => c.inc_base(AcgtBase::T, is_forward)?,
                                    0 => c.inc_base(site.ref_base, is_forward)?,
                                    _ => c.n = c.n.checked_add(1).ok_or(Error::Overflow)?,
                                }
                            }
                        }
                        s_idx += 1;
                    }
                    ref_pos = seg_end;
                    q_pos = q_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                }
                CigarOp::Del => {
                    let seg_end = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                    while s_idx < ref_sites.len() && ref_sites[s_idx].pos0 < seg_end {
                        let site = ref_sites[s_idx];
                        let c = &mut indexed.counters[site.site_idx];
                        c.del = c.del.checked_add(1).ok_or(Error::Overflow)?;
                        s_idx += 1;
                    }
                    ref_pos = seg_end;
                }
                CigarOp::RefSkip => {
                    let seg_end = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                    if s_idx < ref_sites.len() && ref_sites[s_idx].pos0 < seg_end {
                        s_idx += ref_sites[s_idx..].partition_point(|s| s.pos0 < seg_end);
                    }
                    ref_pos = seg_end;
                }
                CigarOp::Ins | CigarOp::SoftClip => {
                    q_pos = q_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                }
                CigarOp::HardClip | CigarOp::Pad => {}
            }
            if s_idx >= ref_sites.len() {
                break;
            }
        }
        Ok(())
    }

    fn finish(self, bgzf_eof_present: bool) -> Result<AlleleCountsSummary, Error> {
        let counters = self
            .indexed
            .map(|st| st.counters)
            .unwrap_or_else(|| vec![SiteCounters::default(); self.sites.len()]);

        // Assemble exact per-site results in exact VCF input order.
        let mut site_results: Vec<SiteAlleleCounts> = Vec::with_capacity(self.sites.len());
        let mut covered_site_count: u64 = 0;
        let mut total_evaluated_depth: u64 = 0;

        for (site, c) in self.sites.into_iter().zip(counters) {
            let depth =
                c.a.checked_add(c.c)
                    .and_then(|v| v.checked_add(c.g))
                    .and_then(|v| v.checked_add(c.t))
                    .and_then(|v| v.checked_add(c.n))
                    .and_then(|v| v.checked_add(c.del))
                    .ok_or(Error::Overflow)?;

            if depth > 0 {
                covered_site_count = covered_site_count.checked_add(1).ok_or(Error::Overflow)?;
            }
            total_evaluated_depth = total_evaluated_depth
                .checked_add(depth)
                .ok_or(Error::Overflow)?;

            let ref_count = c.get_base(site.ref_base);
            let alt_count = c.get_base(site.alt_base);
            let biallelic = ref_count.checked_add(alt_count).ok_or(Error::Overflow)?;
            let other_count = depth - biallelic;
            let alt_fraction = format_fixed6_ratio(alt_count, biallelic);
            let maf = format_fixed6_ratio(ref_count.min(alt_count), biallelic);
            let strand_counts = if self.config.include_strand_counts {
                let ref_forward = c.get_base_forward(site.ref_base);
                let alt_forward = c.get_base_forward(site.alt_base);
                Some(SiteStrandCounts {
                    a_forward: c.a_fwd,
                    a_reverse: c.a - c.a_fwd,
                    c_forward: c.c_fwd,
                    c_reverse: c.c - c.c_fwd,
                    g_forward: c.g_fwd,
                    g_reverse: c.g - c.g_fwd,
                    t_forward: c.t_fwd,
                    t_reverse: c.t - c.t_fwd,
                    ref_forward,
                    ref_reverse: ref_count - ref_forward,
                    alt_forward,
                    alt_reverse: alt_count - alt_forward,
                    alt_forward_fraction: format_fixed6_ratio(alt_forward, alt_count),
                })
            } else {
                None
            };

            site_results.push(SiteAlleleCounts {
                chrom: site.chrom,
                pos: site.pos,
                ref_base: site.ref_base.as_str().to_string(),
                alt_base: site.alt_base.as_str().to_string(),
                depth,
                a: c.a,
                c: c.c,
                g: c.g,
                t: c.t,
                n: c.n,
                del: c.del,
                ref_count,
                alt_count,
                other_count,
                alt_fraction,
                maf,
                strand_counts,
            });
        }

        let site_count = site_results.len() as u64;
        Ok(AlleleCountsSummary {
            bgzf_eof_present,
            site_count,
            covered_site_count,
            skipped_non_snp_count: self.skipped_non_snp_count,
            total_evaluated_depth,
            sites: site_results,
        })
    }
}

fn map_push_error(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(bam_err) => Error::BamIo(bam_err),
        PushBamError::Callback(cb_err) => cb_err,
    }
}

enum AlleleCountsStreamPhase {
    ReceivingSites {
        config: Config,
        limits: Limits,
        decoder: Box<PushVcfDecoder>,
        sites: Vec<SiteSpec>,
        skipped_non_snp_count: u64,
    },
    StreamingAlignments {
        decoder: Box<PushBamDecoder>,
        acc: AlleleCountsAccumulator,
    },
    AlignmentsEnded {
        acc: AlleleCountsAccumulator,
        bgzf_eof_present: bool,
    },
    Poisoned,
}

/// Push-based incremental `moonwater.bam-allele-counts` session (`ADR-0013` / `moonwater-stream-v1`).
///
/// Ingests port `sites` (plain-text VCF 4.x) incrementally via [`PushVcfDecoder`],
/// validates and indexes retained biallelic SNP sites on [`Self::end_sites`], then streams
/// port `alignments` (BGZF/gzip BAM) record-by-record in `O(1)` memory per record via
/// [`PushBamDecoder`], sharing 100% of parsing, site-indexing, allele counting, and
/// canonical JSON logic with [`compute_allele_counts`].
pub struct BamAlleleCountsStream {
    phase: AlleleCountsStreamPhase,
}

impl BamAlleleCountsStream {
    /// Create a new push-streaming allele-counts session after validating `config`.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let decoder = Box::new(PushVcfDecoder::with_limits(limits.to_vcfio()));
        Ok(Self {
            phase: AlleleCountsStreamPhase::ReceivingSites {
                config,
                limits,
                decoder,
                sites: Vec::new(),
                skipped_non_snp_count: 0,
            },
        })
    }

    /// Push a chunk of plain-text VCF 4.x bytes to port `sites`.
    pub fn push_sites(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let res = match &mut self.phase {
            AlleleCountsStreamPhase::ReceivingSites {
                config,
                decoder,
                sites,
                skipped_non_snp_count,
                ..
            } => {
                let non_snp_policy = config.non_snp_policy;
                decoder
                    .push(chunk, &mut |_hdr, vcf_rec, _raw, line_no, rec_idx| {
                        let maybe_snp = AcgtBase::from_single_ascii(&vcf_rec.ref_allele)
                            .zip(AcgtBase::from_single_ascii(&vcf_rec.alt_raw))
                            .filter(|(r, a)| r != a);
                        match maybe_snp {
                            Some((ref_base, alt_base)) => {
                                sites.push(SiteSpec {
                                    chrom: vcf_rec.chrom.clone(),
                                    pos: vcf_rec.pos,
                                    ref_base,
                                    alt_base,
                                });
                            }
                            None => match non_snp_policy {
                                NonSnpPolicy::Reject => {
                                    return Err(Error::NonSnpSite {
                                        line: line_no,
                                        record: rec_idx,
                                    });
                                }
                                NonSnpPolicy::Skip => {
                                    *skipped_non_snp_count = skipped_non_snp_count
                                        .checked_add(1)
                                        .ok_or(Error::Overflow)?;
                                }
                            },
                        }
                        Ok(())
                    })
                    .map_err(|e| match e {
                        PushVcfError::Decode(ve) => Error::VcfIo(ve),
                        PushVcfError::Callback(ce) => ce,
                    })
            }
            AlleleCountsStreamPhase::Poisoned => {
                return Err(Error::InvalidConfig(
                    "bam-allele-counts stream has already failed".to_string(),
                ));
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "cannot push port `sites` after sites EOF".to_string(),
                ));
            }
        };
        if res.is_err() {
            self.phase = AlleleCountsStreamPhase::Poisoned;
        }
        res
    }

    /// Signal EOF on port `sites`, finalize VCF biallelic SNP site validation,
    /// and initialize the BAM push decoder.
    pub fn end_sites(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, AlleleCountsStreamPhase::Poisoned);
        match phase {
            AlleleCountsStreamPhase::ReceivingSites {
                config,
                limits,
                mut decoder,
                mut sites,
                mut skipped_non_snp_count,
            } => {
                let non_snp_policy = config.non_snp_policy;
                decoder
                    .finish(&mut |_hdr, vcf_rec, _raw, line_no, rec_idx| {
                        let maybe_snp = AcgtBase::from_single_ascii(&vcf_rec.ref_allele)
                            .zip(AcgtBase::from_single_ascii(&vcf_rec.alt_raw))
                            .filter(|(r, a)| r != a);
                        match maybe_snp {
                            Some((ref_base, alt_base)) => {
                                sites.push(SiteSpec {
                                    chrom: vcf_rec.chrom.clone(),
                                    pos: vcf_rec.pos,
                                    ref_base,
                                    alt_base,
                                });
                            }
                            None => match non_snp_policy {
                                NonSnpPolicy::Reject => {
                                    return Err(Error::NonSnpSite {
                                        line: line_no,
                                        record: rec_idx,
                                    });
                                }
                                NonSnpPolicy::Skip => {
                                    skipped_non_snp_count = skipped_non_snp_count
                                        .checked_add(1)
                                        .ok_or(Error::Overflow)?;
                                }
                            },
                        }
                        Ok(())
                    })
                    .map_err(|e| match e {
                        PushVcfError::Decode(ve) => Error::VcfIo(ve),
                        PushVcfError::Callback(ce) => ce,
                    })?;
                let bam_decoder = Box::new(PushBamDecoder::with_require_bgzf_eof(
                    limits.to_bamio(),
                    config.require_bgzf_eof,
                ));
                let acc = AlleleCountsAccumulator::new(config, sites, skipped_non_snp_count);
                self.phase = AlleleCountsStreamPhase::StreamingAlignments {
                    decoder: bam_decoder,
                    acc,
                };
                Ok(())
            }
            AlleleCountsStreamPhase::Poisoned => Err(Error::InvalidConfig(
                "bam-allele-counts stream has already failed".to_string(),
            )),
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `sites` has already reached EOF".to_string(),
                ))
            }
        }
    }

    /// Push a chunk of compressed BAM bytes to port `alignments`.
    pub fn push_alignments(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let AlleleCountsStreamPhase::StreamingAlignments { decoder, acc } = &mut self.phase else {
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
    /// drop the BAM decoder before final summary assembly.
    pub fn end_alignments(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, AlleleCountsStreamPhase::Poisoned);
        match phase {
            AlleleCountsStreamPhase::StreamingAlignments {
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
                self.phase = AlleleCountsStreamPhase::AlignmentsEnded {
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

    /// Assemble and return the final exact [`AlleleCountsSummary`] after both ports reached EOF.
    pub fn finish(self) -> Result<AlleleCountsSummary, Error> {
        match self.phase {
            AlleleCountsStreamPhase::AlignmentsEnded {
                acc,
                bgzf_eof_present,
            } => acc.finish(bgzf_eof_present),
            _ => Err(Error::InvalidConfig(
                "cannot finish bam-allele-counts stream before both `sites` and `alignments` reach EOF"
                    .to_string(),
            )),
        }
    }
}

/// Record-level `moonwater.bam-allele-counts` sink for fused multi-consumer BAM
/// pipelines (Constitution Article 13).
///
/// Shares 100% of VCF site indexing, CIGAR/base-quality traversal, strand-split
/// counting, and canonical JSON logic with [`compute_allele_counts`] while allowing
/// a fused recipe runner to decompress BGZF and decode each [`BamRecordBuf`] once.
pub struct BamAlleleCountsRecordSink {
    acc: AlleleCountsAccumulator,
}

impl BamAlleleCountsRecordSink {
    /// Parse `sites_reader`, validate `config`, and construct a record-level allele-count sink.
    pub fn new<RS: BufRead>(
        sites_reader: RS,
        config: Config,
        limits: &Limits,
    ) -> Result<Self, Error> {
        config.validate()?;
        if limits.threads == 0 {
            return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
        }
        let (sites, skipped_non_snp_count) = parse_sites(sites_reader, &config, limits)?;
        Ok(Self {
            acc: AlleleCountsAccumulator::new(config, sites, skipped_non_snp_count),
        })
    }

    /// Index SNP sites against a shared decoded [`BamHeader`] and enforce `chromMismatchPolicy`.
    pub fn init_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        self.acc.init_bam_header(header)
    }

    /// Observe one already-decoded [`BamRecordBuf`] from a shared BAM stream.
    pub fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        self.acc.observe_record(header, rec)
    }

    /// Finalize exact [`AlleleCountsSummary`], enforcing `config.require_bgzf_eof`.
    pub fn finish(
        mut self,
        header: &BamHeader,
        bgzf_eof_present: bool,
    ) -> Result<AlleleCountsSummary, Error> {
        if self.acc.config.require_bgzf_eof && !bgzf_eof_present {
            return Err(Error::BamIo(BamError::MissingBgzfEof));
        }
        if !self.acc.is_header_initialized() {
            self.acc.init_bam_header(header)?;
        }
        self.acc.finish(bgzf_eof_present)
    }
}

/// Compute exact per-site base and deletion allele counts from a BGZF/gzip-compressed
/// SAMv1 §4.2 BAM stream (`alignments`) across plain-text VCF 4.x biallelic SNP sites (`sites`).
pub fn compute_allele_counts<RB: Read, RS: BufRead>(
    alignments: RB,
    sites_reader: RS,
    config: &Config,
    limits: &Limits,
) -> Result<AlleleCountsSummary, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    // 1. Parse all VCF 4.x sites in exact input order while enforcing biallelic SNP policy.
    let (sites, skipped_non_snp_count) = parse_sites(sites_reader, config, limits)?;

    // 2. Open BAM reader and inspect the reference sequence dictionary.
    let mut bam_reader = BamReader::new(alignments, limits.to_bamio()).map_err(Error::BamIo)?;
    let header = bam_reader.header().clone();

    // 3. Index retained SNP sites per BAM `ref_id` sorted by `(pos0, site_idx)` and enforce `chromMismatchPolicy`.
    let mut acc = AlleleCountsAccumulator::new(config.clone(), sites, skipped_non_snp_count);
    acc.init_bam_header(&header)?;

    // 4. Stream BAM alignment records with zero per-read heap allocations.
    let mut rec = BamRecordBuf::new();
    while bam_reader.next_record(&mut rec).map_err(Error::BamIo)? {
        acc.observe_record(&header, &rec)?;
    }

    let bgzf_eof_present = bam_reader
        .finish(config.require_bgzf_eof)
        .map_err(Error::BamIo)?;

    // 5. Assemble exact per-site results in exact VCF input order.
    acc.finish(bgzf_eof_present)
}

/// Parse strict scientific configuration JSON for `moonwater.bam-allele-counts` v1.0.0.
///
/// Accepts `{}` (resolving all defaults) or any subset of:
/// `minMapq`, `minBaseq`, `primaryOnly`, `nonSnpPolicy`,
/// `chromMismatchPolicy`, `requireBgzfEof`.
/// Rejects unknown keys, duplicate keys, wrong JSON types, out-of-range integers,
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
    let mut seen_min_baseq = false;
    let mut seen_primary_only = false;
    let mut seen_non_snp_policy = false;
    let mut seen_chrom_mismatch = false;
    let mut seen_require_eof = false;
    let mut seen_include_strand_counts = false;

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
                "minBaseq" => {
                    if seen_min_baseq {
                        return Err(Error::InvalidConfig("duplicate key `minBaseq`".to_string()));
                    }
                    seen_min_baseq = true;
                    let val = parser.parse_u64("minBaseq")?;
                    if val > u64::from(MAX_BASEQ) {
                        return Err(Error::InvalidConfig(format!(
                            "`minBaseq` ({val}) must be an integer in 0..={MAX_BASEQ}"
                        )));
                    }
                    config.min_baseq = val as u8;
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
                "nonSnpPolicy" => {
                    if seen_non_snp_policy {
                        return Err(Error::InvalidConfig(
                            "duplicate key `nonSnpPolicy`".to_string(),
                        ));
                    }
                    seen_non_snp_policy = true;
                    let raw = parser.parse_string()?;
                    config.non_snp_policy = NonSnpPolicy::parse(&raw)?;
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
                "includeStrandCounts" => {
                    if seen_include_strand_counts {
                        return Err(Error::InvalidConfig(
                            "duplicate key `includeStrandCounts`".to_string(),
                        ));
                    }
                    seen_include_strand_counts = true;
                    config.include_strand_counts = parser.parse_bool("includeStrandCounts")?;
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
        assert_eq!(format_fixed6_ratio(1, 4).as_deref(), Some("0.250000"));
        assert_eq!(format_fixed6_ratio(1, 3).as_deref(), Some("0.333333"));
        assert_eq!(format_fixed6_ratio(2, 3).as_deref(), Some("0.666667"));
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
    fn normalize_chrom_matches_moonwater_canonical_rules() {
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

    #[test]
    fn parse_config_defaults_and_rejections() {
        let def = parse_config(b"{}").unwrap();
        assert_eq!(def, Config::default());

        let custom = parse_config(
            br#"{
                "minMapq": 20,
                "minBaseq": 30,
                "primaryOnly": false,
                "nonSnpPolicy": "skip",
                "chromMismatchPolicy": "ignore",
                "requireBgzfEof": true
            }"#,
        )
        .unwrap();
        assert_eq!(custom.min_mapq, 20);
        assert_eq!(custom.min_baseq, 30);
        assert!(!custom.primary_only);
        assert_eq!(custom.non_snp_policy, NonSnpPolicy::Skip);
        assert_eq!(custom.chrom_mismatch_policy, ChromMismatchPolicy::Ignore);
        assert!(custom.require_bgzf_eof);

        for bad in [
            b"[]".as_slice(),
            b"{\"unknown\":1}",
            b"{\"minMapq\":256}",
            b"{\"minMapq\":-1}",
            b"{\"minMapq\":1.5}",
            b"{\"minMapq\":true}",
            b"{\"minBaseq\":94}",
            b"{\"minBaseq\":-1}",
            b"{\"minBaseq\":20.5}",
            b"{\"primaryOnly\":1}",
            b"{\"nonSnpPolicy\":\"warn\"}",
            b"{\"chromMismatchPolicy\":\"warn\"}",
            b"{\"requireBgzfEof\":0}",
            b"{\"minMapq\":1,\"minMapq\":2}",
            b"{\"minBaseq\":10,\"minBaseq\":20}",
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
    fn canonical_json_emits_strict_alphabetical_keys() {
        let summary = AlleleCountsSummary {
            bgzf_eof_present: true,
            site_count: 1,
            covered_site_count: 1,
            skipped_non_snp_count: 2,
            total_evaluated_depth: 5,
            sites: vec![SiteAlleleCounts {
                chrom: "chr1".to_string(),
                pos: 105,
                ref_base: "A".to_string(),
                alt_base: "G".to_string(),
                depth: 5,
                a: 3,
                c: 0,
                g: 1,
                t: 0,
                n: 0,
                del: 1,
                ref_count: 3,
                alt_count: 1,
                other_count: 1,
                alt_fraction: Some("0.250000".to_string()),
                maf: Some("0.250000".to_string()),
                strand_counts: None,
            }],
        };
        assert_eq!(
            String::from_utf8(summary.to_canonical_json()).unwrap(),
            r#"{"bgzfEofPresent":true,"coveredSiteCount":1,"siteCount":1,"sites":[{"a":3,"alt":"G","altCount":1,"altFraction":"0.250000","c":0,"chrom":"chr1","del":1,"depth":5,"g":1,"maf":"0.250000","n":0,"otherCount":1,"pos":105,"ref":"A","refCount":3,"t":0}],"skippedNonSnpCount":2,"totalEvaluatedDepth":5}"#
        );
    }

    #[test]
    fn strand_split_emits_alphabetical_strand_fields_and_exact_ffpe_bias_ratio() {
        let bam = include_bytes!("../fixtures/sample.bam");
        let sites = include_bytes!("../fixtures/sites.vcf");

        let default_res = compute_allele_counts(
            bam.as_slice(),
            sites.as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();
        let default_json = String::from_utf8(default_res.to_canonical_json()).unwrap();
        assert!(!default_json.contains("aForward"));
        assert!(!default_json.contains("altForwardFraction"));

        let cfg = parse_config(br#"{"includeStrandCounts":true}"#).unwrap();
        let strand_res =
            compute_allele_counts(bam.as_slice(), sites.as_slice(), &cfg, &Limits::default())
                .unwrap();
        for (plain, stranded) in default_res.sites.iter().zip(strand_res.sites.iter()) {
            let sc = stranded
                .strand_counts
                .as_ref()
                .expect("strand_counts populated");
            assert_eq!(sc.a_forward + sc.a_reverse, plain.a);
            assert_eq!(sc.c_forward + sc.c_reverse, plain.c);
            assert_eq!(sc.g_forward + sc.g_reverse, plain.g);
            assert_eq!(sc.t_forward + sc.t_reverse, plain.t);
            assert_eq!(sc.ref_forward + sc.ref_reverse, plain.ref_count);
            assert_eq!(sc.alt_forward + sc.alt_reverse, plain.alt_count);
            if plain.alt_count == 0 {
                assert_eq!(sc.alt_forward_fraction, None);
            } else {
                assert!(sc.alt_forward_fraction.is_some());
            }
        }
        let stranded_json = String::from_utf8(strand_res.to_canonical_json()).unwrap();
        assert!(stranded_json.contains("\"aForward\":"));
        assert!(stranded_json.contains("\"altForwardFraction\":"));
        assert!(stranded_json.contains("\"tReverse\":"));
    }
}
