//! Moonwater Microtool: `moonwater.bam-mod-pileup`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-mod-pileup-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter (Constitution Article 10,
//! ADR-0012 Option 2A reusing `moonwater-bamio` and ADR-0004 `flate2 1.1.11` /
//! `miniz_oxide 0.9.1`).
//! External dependency (via `moonwater-bamio`): `flate2`
//! (`default-features = false, features = ["rust_backend"]`), pure-Rust DEFLATE
//! via `miniz_oxide` + `crc32fast`, zero C dependencies, portable across native,
//! `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(targets)-bounded-state`; inputs `alignments` (stream-probe); emission `on-port-eof` (pipelineBreaker: `true`,
//! volume: `preserving`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bam_mod_pileup::{pileup, Config, Limits, BGZF_EOF_BLOCK};
//!
//! // Minimal valid BGZF-compressed header-only BAM (0 references, 0 records).
//! let mut bam = vec![
//!     0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
//!     0x42, 0x43, 0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80,
//!     0x02, 0x00, 0x7c, 0xb1, 0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
//! ];
//! bam.extend_from_slice(&BGZF_EOF_BLOCK);
//!
//! let res = pileup(bam.as_slice(), &Config::default(), Limits::default()).unwrap();
//! assert!(res.bgzf_eof_present);
//! assert!(res.sites.is_empty());
//! assert!(res.to_bed_bytes().is_empty());
//! ```

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read, Write};

use moonwater_bamio::{
    AuxValue, BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, PushBamDecoder, PushBamError,
};

pub use moonwater_bamio::{
    BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_REF_NAME_BYTES,
};

/// Default maximum reference sequences permitted in a BAM header dictionary.
pub const DEFAULT_MAX_REFERENCES: usize = moonwater_bamio::DEFAULT_MAX_REFERENCES as usize;

/// Canonical unmodified nucleotide base on the called strand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanonicalBase {
    A,
    C,
    G,
    T,
}

impl CanonicalBase {
    /// Uppercase ASCII byte representation (`b'A'`, `b'C'`, `b'G'`, `b'T'`).
    #[inline]
    pub const fn as_byte(self) -> u8 {
        match self {
            CanonicalBase::A => b'A',
            CanonicalBase::C => b'C',
            CanonicalBase::G => b'G',
            CanonicalBase::T => b'T',
        }
    }

    /// Watson-Crick complement base (`A <-> T`, `C <-> G`).
    #[inline]
    pub const fn complement_byte(self) -> u8 {
        match self {
            CanonicalBase::A => b'T',
            CanonicalBase::C => b'G',
            CanonicalBase::G => b'C',
            CanonicalBase::T => b'A',
        }
    }

    /// Parse strict uppercase `"A"`, `"C"`, `"G"`, or `"T"`.
    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "A" => Some(CanonicalBase::A),
            "C" => Some(CanonicalBase::C),
            "G" => Some(CanonicalBase::G),
            "T" => Some(CanonicalBase::T),
            _ => None,
        }
    }
}

/// Genomic strand for an aggregated base-modification site (`'+' < '-'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Strand {
    Plus = 0,
    Minus = 1,
}

impl Strand {
    /// ASCII strand symbol (`'+'` or `'-'`).
    #[inline]
    pub const fn as_char(self) -> char {
        match self {
            Strand::Plus => '+',
            Strand::Minus => '-',
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-mod-pileup` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Canonical unmodified base on the called strand (`A`, `C`, `G`, or `T`; default `C`).
    pub base: CanonicalBase,
    /// Non-empty list of unique single-character ASCII alphabetic SAMv1 §1.7 modification codes
    /// (default `vec![b'm']`).
    pub mod_codes: Vec<u8>,
    /// Minimum mapping quality (`0..=255`; default `0`). When `> 0`, reads with `mapq == 255`
    /// or `mapq < min_mapq` are excluded.
    pub min_mapq: u8,
    /// When `true` (default), skips unmapped (`0x4`), secondary (`0x100`), QC-fail (`0x200`),
    /// duplicate (`0x400`), and supplementary (`0x800`) records. Even when `false`, unmapped
    /// (`0x4`) and unplaced (`ref_id < 0` or `pos < 0`) records are always skipped.
    pub primary_only: bool,
    /// Minimum combined SAMv1 `ML` probability byte (`0..=255`; default `128`, `>= 50%`) to count
    /// a call as modified. Must satisfy `max_unmod_prob_byte < min_mod_prob_byte`.
    pub min_mod_prob_byte: u8,
    /// Maximum combined SAMv1 `ML` probability byte (`0..=255`; default `127`, `< 50%`) to count
    /// a call as canonical unmodified. Must satisfy `max_unmod_prob_byte < min_mod_prob_byte`.
    pub max_unmod_prob_byte: u8,
    /// Minimum `valid_cov = mod_count + unmod_count` required to emit a site (`>= 1`; default `1`).
    pub min_valid_cov: u64,
    /// When `true`, fail closed with [`Error::MissingBgzfEof`] if the trailing 28-byte SAMv1
    /// §4.1.2 BGZF EOF marker is absent (default `false`).
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base: CanonicalBase::C,
            mod_codes: vec![b'm'],
            min_mapq: 0,
            primary_only: true,
            min_mod_prob_byte: 128,
            max_unmod_prob_byte: 127,
            min_valid_cov: 1,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate all scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.mod_codes.is_empty() {
            return Err(Error::InvalidConfig(
                "`modCodes` must be a non-empty array of single-character ASCII modification codes"
                    .to_string(),
            ));
        }
        let mut seen = [false; 128];
        for &code in &self.mod_codes {
            if !code.is_ascii_alphabetic() {
                return Err(Error::InvalidConfig(
                    "`modCodes` entries must be single ASCII alphabetic characters (`A`-`Z`, `a`-`z`)"
                        .to_string(),
                ));
            }
            let idx = usize::from(code);
            if seen[idx] {
                return Err(Error::InvalidConfig(format!(
                    "duplicate modification code `{}` in `modCodes`",
                    code as char
                )));
            }
            seen[idx] = true;
        }
        if self.max_unmod_prob_byte >= self.min_mod_prob_byte {
            return Err(Error::InvalidConfig(format!(
                "`maxUnmodProbByte` ({}) must be strictly less than `minModProbByte` ({})",
                self.max_unmod_prob_byte, self.min_mod_prob_byte
            )));
        }
        if self.min_valid_cov < 1 {
            return Err(Error::InvalidConfig(
                "`minValidCov` must be an integer >= 1".to_string(),
            ));
        }
        Ok(())
    }

    #[inline]
    fn mod_code_lookup(&self) -> [bool; 128] {
        let mut lut = [false; 128];
        for &c in &self.mod_codes {
            if (c as usize) < 128 {
                lut[c as usize] = true;
            }
        }
        lut
    }
}

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BAM bytes permitted before failing with [`Error::DecompressedTooLarge`].
    pub max_decompressed_bytes: u64,
    /// Maximum reference entries (`n_ref`) permitted in the BAM header dictionary.
    pub max_references: usize,
    /// Maximum byte length (`l_name`) permitted for a single reference sequence name.
    pub max_ref_name_bytes: usize,
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF inflation.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            threads: moonwater_bamio::DEFAULT_THREADS,
        }
    }
}

impl Limits {
    /// Construct execution limits with an explicit decompressed byte ceiling.
    pub const fn new(max_decompressed_bytes: u64) -> Self {
        Self {
            max_decompressed_bytes,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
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
            max_references: u32::try_from(self.max_references).unwrap_or(u32::MAX),
            max_ref_name_bytes: self.max_ref_name_bytes,
            max_header_text_bytes: usize::MAX,
            threads: self.threads,
        }
    }
}

/// Per-site aggregated modified / unmodified counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SiteCounts {
    mod_count: u64,
    unmod_count: u64,
}

/// One aggregated genomic base-modification pileup site meeting `minValidCov`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PileupSite {
    pub chrom: String,
    pub start: u64,
    pub end: u64,
    pub mod_count: u64,
    pub unmod_count: u64,
    pub strand: Strand,
}

impl PileupSite {
    /// Exact total valid coverage (`mod_count + unmod_count`).
    #[inline]
    pub const fn valid_cov(&self) -> u64 {
        self.mod_count + self.unmod_count
    }
}

/// Complete deterministic pileup result returned by [`pileup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PileupResult {
    /// Sites sorted by `(ref_id, start, strand)` where `'+' < '-'`, filtered by `minValidCov`.
    pub sites: Vec<PileupSite>,
    /// Whether the trailing 28-byte SAMv1 §4.1.2 BGZF EOF block was present.
    pub bgzf_eof_present: bool,
}

impl PileupResult {
    /// Write exact 8-column BED3+ TSV (`chrom\tstart\tend\tmodFraction\tvalidCov\tmodCount\tunmodCount\tstrand\n`).
    pub fn write_bed<W: Write>(&self, mut writer: W) -> Result<(), Error> {
        for site in &self.sites {
            let valid_cov = site
                .mod_count
                .checked_add(site.unmod_count)
                .ok_or(Error::Overflow)?;
            let frac = format_mod_fraction(site.mod_count, valid_cov);
            writeln!(
                writer,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                site.chrom,
                site.start,
                site.end,
                frac,
                valid_cov,
                site.mod_count,
                site.unmod_count,
                site.strand.as_char(),
            )
            .map_err(Error::Io)?;
        }
        writer.flush().map_err(Error::Io)?;
        Ok(())
    }

    /// Serialize to exact canonical BED3+ UTF-8 bytes.
    pub fn to_bed_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.sites.len() * 48);
        // Writing to Vec<u8> is infallible.
        let _ = self.write_bed(&mut out);
        out
    }
}

/// Format exact `mod_count / valid_cov` to 6 decimal places using exact `u128`
/// `round-half-to-even` arithmetic (zero IEEE 754 floating-point drift).
///
/// Precondition: `valid_cov >= 1` and `mod_count <= valid_cov`.
pub fn format_mod_fraction(mod_count: u64, valid_cov: u64) -> String {
    const SCALE: u128 = 1_000_000;
    debug_assert!(valid_cov >= 1 && mod_count <= valid_cov);
    let num = u128::from(mod_count) * SCALE;
    let den = u128::from(valid_cov);
    let q = num / den;
    let r = num % den;
    let twice_r = r * 2;
    let rounded = if twice_r > den || (twice_r == den && (q & 1) == 1) {
        q + 1
    } else {
        q
    };
    let int_part = rounded / SCALE;
    let frac_part = rounded % SCALE;
    format!("{int_part}.{frac_part:06}")
}

/// Structured PHI-safe error returned by [`pileup`], [`pileup_to_writer`], and [`parse_config`].
///
/// Error messages never echo raw read names (`QNAME`), biological sequences (`SEQ`),
/// quality scores (`QUAL`), SAM header lines, reference names, or raw `MM`/`ML` tag strings.
#[derive(Debug)]
pub enum Error {
    /// Invalid or malformed JSON scientific configuration (exit code 3).
    InvalidConfig(String),
    /// Empty input, plain-text SAM, CRAM, non-gzip bytes, or invalid `BAM\x01` magic (exit code 2).
    InvalidBamMagic(String),
    /// Corrupt DEFLATE payload, CRC32/ISIZE mismatch, truncated gzip member, or trailing garbage (exit code 2).
    InvalidGzip(String),
    /// Trailing 28-byte SAMv1 §4.1.2 BGZF EOF block missing while `requireBgzfEof: true` (exit code 2).
    MissingBgzfEof,
    /// Unexpected EOF while reading the BAM header (exit code 2).
    TruncatedBamHeader(String),
    /// Malformed BAM header field (exit code 2).
    InvalidBamHeader(String),
    /// Unexpected EOF while reading a BAM alignment record (exit code 2).
    TruncatedBamRecord { record: u64 },
    /// Malformed BAM alignment record framing or bounds (exit code 2).
    InvalidBamRecord { record: u64, message: String },
    /// Out-of-range `ref_id` or `next_ref_id` (exit code 2).
    InvalidRefId {
        record: u64,
        field: &'static str,
        value: i32,
        reference_count: u32,
    },
    /// Unknown CIGAR operation code `> 8` (exit code 2).
    InvalidCigarOp { record: u64, op: u32 },
    /// Malformed SAMv1 §4.2.4 auxiliary tag framing (exit code 2).
    InvalidAuxData { record: u64 },
    /// Malformed SAMv1 §1.7 `MM`/`Mm`/`ML`/`Ml` base-modification tag (exit code 2).
    InvalidModTag { record: u64, message: String },
    /// Decompressed byte stream exceeded [`Limits::max_decompressed_bytes`] (exit code 4).
    DecompressedTooLarge { limit: u64 },
    /// BAM header reference count exceeded [`Limits::max_references`] (exit code 4).
    TooManyReferences { limit: usize },
    /// BAM header reference name length exceeded [`Limits::max_ref_name_bytes`] (exit code 4).
    RefNameTooLong { limit: usize },
    /// Exact integer counter or coordinate overflowed (exit code 4).
    Overflow,
    /// Underlying input/output failure (exit code 1).
    Io(io::Error),
}

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        match err {
            BamError::InvalidBamMagic(msg) => Error::InvalidBamMagic(msg),
            BamError::InvalidGzip(msg) => Error::InvalidGzip(msg),
            BamError::MissingBgzfEof => Error::MissingBgzfEof,
            BamError::TruncatedBamHeader(msg) => Error::TruncatedBamHeader(msg),
            BamError::InvalidRefName(msg) => Error::InvalidBamHeader(msg),
            BamError::TruncatedBamRecord { record } => Error::TruncatedBamRecord { record },
            BamError::InvalidRecordFraming { record, message }
            | BamError::InvalidReadName { record, message } => {
                Error::InvalidBamRecord { record, message }
            }
            BamError::InvalidRefId {
                record,
                field,
                value,
                reference_count,
            } => Error::InvalidRefId {
                record,
                field,
                value,
                reference_count,
            },
            BamError::InvalidCigarOp { record, op } => Error::InvalidCigarOp { record, op },
            BamError::InvalidAuxData { record } => Error::InvalidAuxData { record },
            BamError::DecompressedTooLarge { limit } => Error::DecompressedTooLarge { limit },
            BamError::HeaderTextTooLarge { limit } => Error::DecompressedTooLarge {
                limit: limit as u64,
            },
            BamError::TooManyReferences { limit } => Error::TooManyReferences {
                limit: limit as usize,
            },
            BamError::RefNameTooLong { limit } => Error::RefNameTooLong { limit },
            BamError::Overflow => Error::Overflow,
            BamError::Io(e) => Error::Io(e),
        }
    }
}

impl Error {
    /// Contract CLI exit code (`1` = I/O, `2` = invalid input, `3` = invalid config, `4` = limit).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidBamMagic(_)
            | Error::InvalidGzip(_)
            | Error::MissingBgzfEof
            | Error::TruncatedBamHeader(_)
            | Error::InvalidBamHeader(_)
            | Error::TruncatedBamRecord { .. }
            | Error::InvalidBamRecord { .. }
            | Error::InvalidRefId { .. }
            | Error::InvalidCigarOp { .. }
            | Error::InvalidAuxData { .. }
            | Error::InvalidModTag { .. } => 2,
            Error::InvalidConfig(_) => 3,
            Error::DecompressedTooLarge { .. }
            | Error::TooManyReferences { .. }
            | Error::RefNameTooLong { .. }
            | Error::Overflow => 4,
        }
    }

    /// Stable machine-readable snake_case error kind identifier.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::InvalidBamMagic(_) => "invalid_bam_magic",
            Error::InvalidGzip(_) => "invalid_gzip",
            Error::MissingBgzfEof => "missing_bgzf_eof",
            Error::TruncatedBamHeader(_) => "truncated_bam_header",
            Error::InvalidBamHeader(_) => "invalid_bam_header",
            Error::TruncatedBamRecord { .. } => "truncated_bam_record",
            Error::InvalidBamRecord { .. } => "invalid_bam_record",
            Error::InvalidRefId { .. } => "invalid_ref_id",
            Error::InvalidCigarOp { .. } => "invalid_cigar_op",
            Error::InvalidAuxData { .. } => "invalid_aux_data",
            Error::InvalidModTag { .. } => "invalid_mod_tag",
            Error::DecompressedTooLarge { .. } => "decompressed_too_large",
            Error::TooManyReferences { .. } => "too_many_references",
            Error::RefNameTooLong { .. } => "ref_name_too_long",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    /// Optional 0-based alignment record index when known.
    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Error::TruncatedBamRecord { record }
            | Error::InvalidBamRecord { record, .. }
            | Error::InvalidRefId { record, .. }
            | Error::InvalidCigarOp { record, .. }
            | Error::InvalidAuxData { record }
            | Error::InvalidModTag { record, .. } => Some(*record),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::InvalidBamMagic(msg) => write!(f, "invalid BAM magic: {msg}"),
            Error::InvalidGzip(msg) => write!(f, "invalid gzip/BGZF stream: {msg}"),
            Error::MissingBgzfEof => write!(
                f,
                "missing 28-byte SAMv1 BGZF EOF marker (required because requireBgzfEof=true)"
            ),
            Error::TruncatedBamHeader(msg) => write!(f, "truncated BAM header: {msg}"),
            Error::InvalidBamHeader(msg) => write!(f, "invalid BAM header: {msg}"),
            Error::TruncatedBamRecord { record } => {
                write!(f, "truncated BAM alignment record (record {record})")
            }
            Error::InvalidBamRecord { record, message } => {
                write!(f, "invalid BAM alignment record: {message} (record {record})")
            }
            Error::InvalidRefId {
                record,
                field,
                value,
                reference_count,
            } => write!(
                f,
                "out-of-range {field} ({value}) for BAM header with {reference_count} reference(s) (record {record})"
            ),
            Error::InvalidCigarOp { record, op } => write!(
                f,
                "invalid CIGAR operation code {op}; expected 0..=8 (record {record})"
            ),
            Error::InvalidAuxData { record } => write!(
                f,
                "malformed auxiliary tag framing in BAM record (record {record})"
            ),
            Error::InvalidModTag { record, message } => write!(
                f,
                "invalid SAMv1 MM/ML base-modification tag: {message} (record {record})"
            ),
            Error::DecompressedTooLarge { limit } => write!(
                f,
                "decompressed BAM stream exceeds max_decompressed_bytes limit ({limit} bytes)"
            ),
            Error::TooManyReferences { limit } => write!(
                f,
                "BAM header reference count exceeds max_references limit ({limit})"
            ),
            Error::RefNameTooLong { limit } => write!(
                f,
                "BAM reference name length exceeds max_ref_name_bytes limit ({limit} bytes)"
            ),
            Error::Overflow => write!(f, "pileup counter or coordinate overflowed"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

#[inline]
const fn complement_iupac(base: u8) -> u8 {
    match base {
        b'A' => b'T',
        b'C' => b'G',
        b'G' => b'C',
        b'T' | b'U' => b'A',
        b'M' => b'K',
        b'K' => b'M',
        b'R' => b'Y',
        b'Y' => b'R',
        b'S' => b'S',
        b'W' => b'W',
        b'V' => b'B',
        b'B' => b'V',
        b'H' => b'D',
        b'D' => b'H',
        b'=' => b'=',
        _ => b'N',
    }
}

#[inline]
fn orig_seq_base(rec: &BamRecordBuf, l_seq: usize, is_reverse: bool, q_orig: usize) -> u8 {
    if is_reverse {
        complement_iupac(rec.seq_base(l_seq - 1 - q_orig))
    } else {
        rec.seq_base(q_orig)
    }
}

/// Reusable per-read scratch state to avoid steady-state heap allocations.
#[derive(Default)]
struct ReadScratch {
    /// Combined saturating `ML` probability sum per BAM query position for genomic `'+'` (`0..l_seq`).
    probs_plus: Vec<u8>,
    /// Combined saturating `ML` probability sum per BAM query position for genomic `'-'` (`0..l_seq`).
    probs_minus: Vec<u8>,
    /// Bit 0 (`0x1`): explicitly called on genomic `'+'`; Bit 1 (`0x2`): explicitly called on genomic `'-'`.
    called: Vec<u8>,
    /// Matching-mod mask for the current `MM` series (`mod_idx -> bool`).
    mod_mask: Vec<bool>,
}

impl ReadScratch {
    fn reset(&mut self, l_seq: usize) {
        self.probs_plus.clear();
        self.probs_plus.resize(l_seq, 0);
        self.probs_minus.clear();
        self.probs_minus.resize(l_seq, 0);
        self.called.clear();
        self.called.resize(l_seq, 0);
    }
}

/// Extracted active `MM`/`ML` (or legacy `Mm`/`Ml`) auxiliary tag pair from one BAM record.
struct ModTags<'a> {
    mm: &'a [u8],
    ml: Option<&'a [u8]>,
}

fn extract_mod_tags<'a>(rec: &'a BamRecordBuf) -> Result<Option<ModTags<'a>>, Error> {
    let record_idx = rec.record_index();
    let mut upper_mm: Option<&'a [u8]> = None;
    let mut upper_ml: Option<&'a [u8]> = None;
    let mut lower_mm: Option<&'a [u8]> = None;
    let mut lower_ml: Option<&'a [u8]> = None;
    let mut upper_mm_bad = false;
    let mut upper_ml_bad = false;
    let mut lower_mm_bad = false;
    let mut lower_ml_bad = false;

    for field in rec.aux_iter() {
        let field = field?;
        match field.tag {
            [b'M', b'M'] => {
                if upper_mm.is_some() || upper_mm_bad {
                    return Err(Error::InvalidModTag {
                        record: record_idx,
                        message: "duplicate MM tag in BAM record".to_string(),
                    });
                }
                match field.value {
                    AuxValue::String(bytes) => upper_mm = Some(bytes),
                    _ => upper_mm_bad = true,
                }
            }
            [b'M', b'L'] => {
                if upper_ml.is_some() || upper_ml_bad {
                    return Err(Error::InvalidModTag {
                        record: record_idx,
                        message: "duplicate ML tag in BAM record".to_string(),
                    });
                }
                match field.value {
                    AuxValue::ArrayU8(bytes) => upper_ml = Some(bytes),
                    _ => upper_ml_bad = true,
                }
            }
            [b'M', b'm'] => {
                if lower_mm.is_some() || lower_mm_bad {
                    return Err(Error::InvalidModTag {
                        record: record_idx,
                        message: "duplicate Mm tag in BAM record".to_string(),
                    });
                }
                match field.value {
                    AuxValue::String(bytes) => lower_mm = Some(bytes),
                    _ => lower_mm_bad = true,
                }
            }
            [b'M', b'l'] => {
                if lower_ml.is_some() || lower_ml_bad {
                    return Err(Error::InvalidModTag {
                        record: record_idx,
                        message: "duplicate Ml tag in BAM record".to_string(),
                    });
                }
                match field.value {
                    AuxValue::ArrayU8(bytes) => lower_ml = Some(bytes),
                    _ => lower_ml_bad = true,
                }
            }
            _ => {}
        }
    }

    if upper_mm_bad {
        return Err(Error::InvalidModTag {
            record: record_idx,
            message: "MM tag must have SAMv1 type Z (string)".to_string(),
        });
    }
    if let Some(mm) = upper_mm {
        if upper_ml_bad {
            return Err(Error::InvalidModTag {
                record: record_idx,
                message: "ML tag must have SAMv1 type B:C (u8 array)".to_string(),
            });
        }
        return Ok(Some(ModTags { mm, ml: upper_ml }));
    }

    if lower_mm_bad {
        return Err(Error::InvalidModTag {
            record: record_idx,
            message: "Mm tag must have SAMv1 type Z (string)".to_string(),
        });
    }
    if let Some(mm) = lower_mm {
        if lower_ml_bad {
            return Err(Error::InvalidModTag {
                record: record_idx,
                message: "Ml tag must have SAMv1 type B:C (u8 array)".to_string(),
            });
        }
        return Ok(Some(ModTags { mm, ml: lower_ml }));
    }

    Ok(None)
}

fn parse_delta_usize(token: &[u8], record: u64) -> Result<usize, Error> {
    if token.is_empty() {
        return Err(Error::InvalidModTag {
            record,
            message: "empty delta entry in MM tag".to_string(),
        });
    }
    let mut val: usize = 0;
    for &b in token {
        if !b.is_ascii_digit() {
            return Err(Error::InvalidModTag {
                record,
                message: "non-digit character in MM delta entry".to_string(),
            });
        }
        val = val
            .checked_mul(10)
            .and_then(|v| v.checked_add(usize::from(b - b'0')))
            .ok_or_else(|| Error::InvalidModTag {
                record,
                message: "MM delta integer overflow".to_string(),
            })?;
    }
    Ok(val)
}

/// Decode and strictly validate SAMv1 §1.7 `MM`/`ML` tags for one alignment record into `scratch`.
///
/// Returns `(implicit_plus, implicit_minus)`.
fn decode_mod_calls(
    rec: &BamRecordBuf,
    tags: ModTags<'_>,
    config: &Config,
    mod_lut: &[bool; 128],
    scratch: &mut ReadScratch,
) -> Result<(bool, bool), Error> {
    let record_idx = rec.record_index();
    let l_seq = usize::try_from(rec.l_seq()).map_err(|_| Error::Overflow)?;
    let is_reverse = rec.is_reverse();
    let target_base = config.base.as_byte();
    let target_comp = config.base.complement_byte();

    scratch.reset(l_seq);
    let mut implicit_plus = false;
    let mut implicit_minus = false;

    let mm = tags.mm;
    let ml = tags.ml.unwrap_or(&[]);
    let mut ml_cursor: usize = 0;

    if mm.is_empty() {
        if !ml.is_empty() {
            return Err(Error::InvalidModTag {
                record: record_idx,
                message: format!("ML length ({}) does not match 0 MM delta entries", ml.len()),
            });
        }
        return Ok((false, false));
    }

    // Standard SAMv1 §1.7 terminates each series with ';'. Allow optional final ';'
    // while strictly rejecting leading ';' or empty ';;' segments.
    let trimmed = mm.strip_suffix(b";").unwrap_or(mm);
    if trimmed.is_empty() {
        return Err(Error::InvalidModTag {
            record: record_idx,
            message: "empty series segment in MM tag".to_string(),
        });
    }

    for series in trimmed.split(|&b| b == b';') {
        if series.len() < 3 {
            return Err(Error::InvalidModTag {
                record: record_idx,
                message: "truncated modification series header in MM tag".to_string(),
            });
        }

        let mm_base = match series[0] {
            b'A' => b'A',
            b'C' => b'C',
            b'G' => b'G',
            b'T' | b'U' => b'T',
            b'N' => b'N',
            _ => {
                return Err(Error::InvalidModTag {
                    record: record_idx,
                    message: "invalid canonical base in MM series header".to_string(),
                });
            }
        };

        let mm_strand = series[1];
        if mm_strand != b'+' && mm_strand != b'-' {
            return Err(Error::InvalidModTag {
                record: record_idx,
                message: "invalid strand character in MM series header; expected '+' or '-'"
                    .to_string(),
            });
        }

        // Parse modification code(s): either [A-Za-z]+ (1 mod per letter) or [0-9]+ (1 ChEBI code).
        scratch.mod_mask.clear();
        let mut idx = 2usize;
        let mut any_mod_matches = false;
        if series[idx].is_ascii_alphabetic() {
            while idx < series.len() && series[idx].is_ascii_alphabetic() {
                let code = series[idx];
                let matched = (code as usize) < 128 && mod_lut[code as usize];
                scratch.mod_mask.push(matched);
                any_mod_matches |= matched;
                idx += 1;
            }
        } else if series[idx].is_ascii_digit() {
            while idx < series.len() && series[idx].is_ascii_digit() {
                idx += 1;
            }
            // Numeric ChEBI code is 1 modification entry in ML and never matches single-char ASCII modCodes.
            scratch.mod_mask.push(false);
        } else {
            return Err(Error::InvalidModTag {
                record: record_idx,
                message: "invalid modification code in MM series header".to_string(),
            });
        }
        let num_mods = scratch.mod_mask.len();

        // Optional mode character '.' (implicit, default) or '?' (explicit).
        let is_implicit = if idx < series.len() {
            match series[idx] {
                b'.' => {
                    idx += 1;
                    true
                }
                b'?' => {
                    idx += 1;
                    false
                }
                b',' => true,
                _ => {
                    return Err(Error::InvalidModTag {
                        record: record_idx,
                        message: "unexpected character after modification codes in MM series"
                            .to_string(),
                    });
                }
            }
        } else {
            true
        };

        // Determine genomic strand and whether this series targets `config.base`.
        let genomic_is_plus = (mm_strand == b'+') != is_reverse;
        let targets_config_base = if mm_base == b'N' {
            true
        } else {
            let called_base = if mm_strand == b'+' {
                mm_base
            } else {
                complement_iupac(mm_base)
            };
            called_base == target_base
        };
        let series_active = targets_config_base && any_mod_matches;

        if series_active && is_implicit {
            if genomic_is_plus {
                implicit_plus = true;
            } else {
                implicit_minus = true;
            }
        }

        if idx == series.len() {
            // 0 delta entries in this series.
            continue;
        }
        if series[idx] != b',' {
            return Err(Error::InvalidModTag {
                record: record_idx,
                message: "expected ',' before delta list in MM series".to_string(),
            });
        }
        let delta_bytes = &series[idx + 1..];
        let expected_bam_base = if genomic_is_plus {
            target_base
        } else {
            target_comp
        };
        let called_bit: u8 = if genomic_is_plus { 1 } else { 2 };

        let mut q_orig: usize = 0;
        for token in delta_bytes.split(|&b| b == b',') {
            let mut skip = parse_delta_usize(token, record_idx)?;

            // Advance `q_orig` to the `(skip + 1)`-th matching occurrence of `mm_base` in `orig_seq`.
            let selected_q_orig = if mm_base == b'N' {
                let target_q = q_orig
                    .checked_add(skip)
                    .ok_or_else(|| Error::InvalidModTag {
                        record: record_idx,
                        message: "MM delta exceeds read length".to_string(),
                    })?;
                if target_q >= l_seq {
                    return Err(Error::InvalidModTag {
                        record: record_idx,
                        message: "MM delta exceeds read length".to_string(),
                    });
                }
                q_orig = target_q + 1;
                target_q
            } else {
                let mut found: Option<usize> = None;
                while q_orig < l_seq {
                    let b = orig_seq_base(rec, l_seq, is_reverse, q_orig);
                    if b == mm_base {
                        if skip == 0 {
                            found = Some(q_orig);
                            q_orig += 1;
                            break;
                        }
                        skip -= 1;
                    }
                    q_orig += 1;
                }
                found.ok_or_else(|| Error::InvalidModTag {
                    record: record_idx,
                    message: "MM delta exceeds matching canonical bases in read sequence"
                        .to_string(),
                })?
            };

            let next_ml = ml_cursor.checked_add(num_mods).ok_or(Error::Overflow)?;
            if next_ml > ml.len() {
                return Err(Error::InvalidModTag {
                    record: record_idx,
                    message: format!(
                        "ML array length ({}) is shorter than required by MM entries",
                        ml.len()
                    ),
                });
            }

            if series_active {
                let q_bam = if is_reverse {
                    l_seq - 1 - selected_q_orig
                } else {
                    selected_q_orig
                };
                let position_matches_base =
                    mm_base != b'N' || rec.seq_base(q_bam) == expected_bam_base;
                if position_matches_base {
                    let prob_vec = if genomic_is_plus {
                        &mut scratch.probs_plus
                    } else {
                        &mut scratch.probs_minus
                    };
                    for (m_idx, &wanted) in scratch.mod_mask.iter().enumerate() {
                        if wanted {
                            let prob = ml[ml_cursor + m_idx];
                            prob_vec[q_bam] = prob_vec[q_bam].saturating_add(prob);
                        }
                    }
                    scratch.called[q_bam] |= called_bit;
                }
            }

            ml_cursor = next_ml;
        }
    }

    if ml_cursor != ml.len() {
        return Err(Error::InvalidModTag {
            record: record_idx,
            message: format!(
                "ML array length ({}) does not match MM entry count ({ml_cursor})",
                ml.len()
            ),
        });
    }

    // If `MM` needed entries (`ml_cursor > 0`) and `ML` was omitted, `ml.len()` was 0 so we
    // already returned an error above; if `ml_cursor == 0`, `ML` may be absent or empty.
    Ok((implicit_plus, implicit_minus))
}

fn validate_ref_names(header: &BamHeader) -> Result<Vec<String>, Error> {
    header
        .references
        .iter()
        .map(|r| {
            if r.name.bytes().any(|b| matches!(b, b'\t' | b'\r' | b'\n')) {
                return Err(Error::InvalidBamHeader(
                    "reference sequence name contains tab or newline character".to_string(),
                ));
            }
            Ok(r.name.clone())
        })
        .collect()
}

/// Shared incremental base-modification pileup accumulator used by both [`pileup`]
/// and [`BamModPileupStream`].
struct PileupAccumulator {
    config: Config,
    mod_lut: [bool; 128],
    target_base: u8,
    target_comp: u8,
    ref_names: Option<Vec<String>>,
    sites_map: BTreeMap<(u32, u64, Strand), SiteCounts>,
    scratch: ReadScratch,
}

impl PileupAccumulator {
    fn new(config: Config) -> Self {
        let mod_lut = config.mod_code_lookup();
        let target_base = config.base.as_byte();
        let target_comp = config.base.complement_byte();
        Self {
            config,
            mod_lut,
            target_base,
            target_comp,
            ref_names: None,
            sites_map: BTreeMap::new(),
            scratch: ReadScratch::default(),
        }
    }

    #[inline]
    fn is_header_initialized(&self) -> bool {
        self.ref_names.is_some()
    }

    fn init_bam_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        if self.ref_names.is_none() {
            self.ref_names = Some(validate_ref_names(header)?);
        }
        Ok(())
    }

    fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        if self.ref_names.is_none() {
            self.init_bam_header(header)?;
        }

        // Unmapped or unplaced reads are always skipped.
        if rec.is_unmapped() || rec.ref_id() < 0 || rec.pos() < 0 {
            return Ok(());
        }

        // Optional primary-only alignment filter.
        if self.config.primary_only
            && (rec.is_secondary()
                || rec.is_qc_fail()
                || rec.is_duplicate()
                || rec.is_supplementary())
        {
            return Ok(());
        }

        // MAPQ filter: when minMapq > 0, unavailable MAPQ (255) and mapq < minMapq are excluded.
        if self.config.min_mapq > 0 && (rec.mapq() == 255 || rec.mapq() < self.config.min_mapq) {
            return Ok(());
        }

        // Extract MM/ML (or legacy Mm/Ml); skip reads cleanly if absent.
        let Some(tags) = extract_mod_tags(rec)? else {
            return Ok(());
        };

        // Validate and decode MM/ML completely before touching the pileup map (fail-closed).
        let (implicit_plus, implicit_minus) =
            decode_mod_calls(rec, tags, &self.config, &self.mod_lut, &mut self.scratch)?;

        let l_seq = usize::try_from(rec.l_seq()).map_err(|_| Error::Overflow)?;
        if l_seq == 0 {
            return Ok(());
        }

        // Resolve effective CIGAR (inline or SAMv1 §4.2.2 CG:B,I long CIGAR) and project to reference.
        let cigar_ops = rec.effective_cigar_ops()?;
        let ref_id = rec.ref_id() as u32;
        let mut ref_pos = rec.pos() as u64;
        let mut q_bam: usize = 0;

        for (op, len) in cigar_ops {
            let len_usize = usize::try_from(len).map_err(|_| Error::Overflow)?;
            let len_u64 = u64::from(len);
            match op {
                CigarOp::Match | CigarOp::Equal | CigarOp::Diff => {
                    let end_q = q_bam.checked_add(len_usize).ok_or(Error::Overflow)?;
                    let end_ref = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                    let active_steps = len_usize.min(l_seq.saturating_sub(q_bam));
                    for step in 0..active_steps {
                        let cur_q = q_bam + step;
                        let cur_ref = ref_pos + step as u64;
                        let called_flags = self.scratch.called[cur_q];
                        let seq_base = rec.seq_base(cur_q);
                        let called_plus = (called_flags & 1) != 0
                            || (implicit_plus && seq_base == self.target_base);
                        let called_minus = (called_flags & 2) != 0
                            || (implicit_minus && seq_base == self.target_comp);

                        if called_plus {
                            let prob = self.scratch.probs_plus[cur_q];
                            if prob >= self.config.min_mod_prob_byte {
                                let entry = self
                                    .sites_map
                                    .entry((ref_id, cur_ref, Strand::Plus))
                                    .or_default();
                                entry.mod_count =
                                    entry.mod_count.checked_add(1).ok_or(Error::Overflow)?;
                            } else if prob <= self.config.max_unmod_prob_byte {
                                let entry = self
                                    .sites_map
                                    .entry((ref_id, cur_ref, Strand::Plus))
                                    .or_default();
                                entry.unmod_count =
                                    entry.unmod_count.checked_add(1).ok_or(Error::Overflow)?;
                            }
                        }

                        if called_minus {
                            let prob = self.scratch.probs_minus[cur_q];
                            if prob >= self.config.min_mod_prob_byte {
                                let entry = self
                                    .sites_map
                                    .entry((ref_id, cur_ref, Strand::Minus))
                                    .or_default();
                                entry.mod_count =
                                    entry.mod_count.checked_add(1).ok_or(Error::Overflow)?;
                            } else if prob <= self.config.max_unmod_prob_byte {
                                let entry = self
                                    .sites_map
                                    .entry((ref_id, cur_ref, Strand::Minus))
                                    .or_default();
                                entry.unmod_count =
                                    entry.unmod_count.checked_add(1).ok_or(Error::Overflow)?;
                            }
                        }
                    }
                    q_bam = end_q;
                    ref_pos = end_ref;
                }
                CigarOp::Ins | CigarOp::SoftClip => {
                    q_bam = q_bam.checked_add(len_usize).ok_or(Error::Overflow)?;
                }
                CigarOp::Del | CigarOp::RefSkip => {
                    ref_pos = ref_pos.checked_add(len_u64).ok_or(Error::Overflow)?;
                }
                CigarOp::HardClip | CigarOp::Pad => {}
            }
        }
        Ok(())
    }

    fn finish(self, header: &BamHeader, bgzf_eof_present: bool) -> Result<PileupResult, Error> {
        let ref_names = match self.ref_names {
            Some(names) => names,
            None => validate_ref_names(header)?,
        };

        let mut sites = Vec::with_capacity(self.sites_map.len());
        for ((ref_id, start, strand), counts) in self.sites_map {
            let valid_cov = counts
                .mod_count
                .checked_add(counts.unmod_count)
                .ok_or(Error::Overflow)?;
            if valid_cov < self.config.min_valid_cov {
                continue;
            }
            let end = start.checked_add(1).ok_or(Error::Overflow)?;
            sites.push(PileupSite {
                chrom: ref_names[ref_id as usize].clone(),
                start,
                end,
                mod_count: counts.mod_count,
                unmod_count: counts.unmod_count,
                strand,
            });
        }

        Ok(PileupResult {
            sites,
            bgzf_eof_present,
        })
    }
}

fn map_push_error(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(bam_err) => Error::from(bam_err),
        PushBamError::Callback(cb_err) => cb_err,
    }
}

/// Push-based incremental `moonwater.bam-mod-pileup` session (`ADR-0013` / `moonwater-stream-v1`).
///
/// Streams arbitrarily chunked BGZF/gzip BAM bytes via [`Self::push`] and finalizes
/// via [`Self::finish`], sharing 100% of SAMv1 §1.7 `MM`/`ML` decoding, CIGAR projection,
/// and BED3+ serialization logic with [`pileup`].
pub struct BamModPileupStream {
    decoder: PushBamDecoder,
    acc: PileupAccumulator,
}

impl BamModPileupStream {
    /// Create a new push-streaming base-modification pileup session after validating `config`.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let decoder =
            PushBamDecoder::with_require_bgzf_eof(limits.to_bamio(), config.require_bgzf_eof);
        let acc = PileupAccumulator::new(config);
        Ok(Self { decoder, acc })
    }

    /// Push the next chunk of compressed BAM bytes and accumulate any decoded records.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let acc = &mut self.acc;
        self.decoder
            .push(chunk, &mut |header, rec| acc.observe_record(header, rec))
            .map_err(map_push_error)?;
        if !self.acc.is_header_initialized() {
            if let Some(header) = self.decoder.header() {
                self.acc.init_bam_header(header)?;
            }
        }
        Ok(())
    }

    /// Signal EOF on the BAM stream, verify trailers and `requireBgzfEof`, and
    /// return the deterministic [`PileupResult`].
    pub fn finish(mut self) -> Result<PileupResult, Error> {
        let acc = &mut self.acc;
        let (header, bgzf_eof_present) = self
            .decoder
            .finish(&mut |hdr, rec| acc.observe_record(hdr, rec))
            .map_err(map_push_error)?;
        self.acc.finish(&header, bgzf_eof_present)
    }
}

/// Record-level BAM consumer sink for Phase E single-pass `BamFanoutKernel` fusion (ADR-0025, ADR-0037).
pub struct BamModPileupRecordSink {
    acc: PileupAccumulator,
}

impl BamModPileupRecordSink {
    pub fn new(config: Config, limits: &Limits) -> Result<Self, Error> {
        config.validate()?;
        if limits.threads == 0 {
            return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
        }
        Ok(Self {
            acc: PileupAccumulator::new(config),
        })
    }

    pub fn init_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        self.acc.init_bam_header(header)
    }

    pub fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        self.acc.observe_record(header, rec)
    }

    pub fn finish(
        mut self,
        header: &BamHeader,
        bgzf_eof_present: bool,
    ) -> Result<PileupResult, Error> {
        if self.acc.config.require_bgzf_eof && !bgzf_eof_present {
            return Err(Error::from(BamError::MissingBgzfEof));
        }
        if !self.acc.is_header_initialized() {
            self.acc.init_bam_header(header)?;
        }
        self.acc.finish(header, bgzf_eof_present)
    }
}

/// Stream a SAMv1 §4.2 BAM stream (BGZF or RFC 1952 gzip) and compute exact
/// genomic base-modification pileup counts from SAMv1 §1.7 `MM`/`ML` (or legacy
/// `Mm`/`Ml`) tags.
pub fn pileup<R: Read>(reader: R, config: &Config, limits: Limits) -> Result<PileupResult, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    let mut bam = BamReader::new(reader, limits.to_bamio())?;
    let header = bam.header().clone();
    let mut acc = PileupAccumulator::new(config.clone());
    acc.init_bam_header(&header)?;

    let mut rec = BamRecordBuf::new();
    while bam.next_record(&mut rec)? {
        acc.observe_record(&header, &rec)?;
    }

    let bgzf_eof_present = bam.finish(config.require_bgzf_eof)?;
    acc.finish(&header, bgzf_eof_present)
}

/// Stream a BAM input, compute exact base-modification pileup, and write 8-column BED3+ TSV
/// directly to `writer`. Returns the number of emitted genomic sites.
pub fn pileup_to_writer<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<usize, Error> {
    let result = pileup(reader, config, limits)?;
    let count = result.sites.len();
    result.write_bed(writer)?;
    Ok(count)
}

/// Strict zero-dependency JSON configuration parser for `moonwater.bam-mod-pileup` v1.0.0.
///
/// Accepts `{}` (all defaults) or any subset of:
/// `base`, `modCodes`, `minMapq`, `primaryOnly`, `minModProbByte`, `maxUnmodProbByte`,
/// `minValidCov`, `requireBgzfEof`.
/// Rejects unknown keys, duplicate keys, wrong types, out-of-range integers, invalid
/// thresholds, non-object JSON, invalid UTF-8, and trailing bytes with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut base: Option<CanonicalBase> = None;
    let mut mod_codes: Option<Vec<u8>> = None;
    let mut min_mapq: Option<u8> = None;
    let mut primary_only: Option<bool> = None;
    let mut min_mod_prob_byte: Option<u8> = None;
    let mut max_unmod_prob_byte: Option<u8> = None;
    let mut min_valid_cov: Option<u64> = None;
    let mut require_bgzf_eof: Option<bool> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "base" => {
                    if base.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `base`".to_string()));
                    }
                    let raw = p.parse_string()?;
                    base = Some(CanonicalBase::from_config_str(&raw).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "invalid `base` `{raw}`; expected one of \"A\", \"C\", \"G\", \"T\""
                        ))
                    })?);
                }
                "modCodes" => {
                    if mod_codes.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `modCodes`".to_string()));
                    }
                    let raw_list = p.parse_string_array("modCodes")?;
                    let mut parsed = Vec::with_capacity(raw_list.len());
                    for entry in raw_list {
                        let bytes = entry.as_bytes();
                        if bytes.len() != 1 || !bytes[0].is_ascii_alphabetic() {
                            return Err(Error::InvalidConfig(format!(
                                "invalid modification code `{entry}` in `modCodes`; expected a single ASCII letter"
                            )));
                        }
                        parsed.push(bytes[0]);
                    }
                    mod_codes = Some(parsed);
                }
                "minMapq" => {
                    if min_mapq.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `minMapq`".to_string()));
                    }
                    min_mapq = Some(p.parse_u8("minMapq")?);
                }
                "primaryOnly" => {
                    if primary_only.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `primaryOnly`".to_string(),
                        ));
                    }
                    primary_only = Some(p.parse_bool("primaryOnly")?);
                }
                "minModProbByte" => {
                    if min_mod_prob_byte.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `minModProbByte`".to_string(),
                        ));
                    }
                    min_mod_prob_byte = Some(p.parse_u8("minModProbByte")?);
                }
                "maxUnmodProbByte" => {
                    if max_unmod_prob_byte.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `maxUnmodProbByte`".to_string(),
                        ));
                    }
                    max_unmod_prob_byte = Some(p.parse_u8("maxUnmodProbByte")?);
                }
                "minValidCov" => {
                    if min_valid_cov.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `minValidCov`".to_string(),
                        ));
                    }
                    min_valid_cov = Some(p.parse_u64("minValidCov")?);
                }
                "requireBgzfEof" => {
                    if require_bgzf_eof.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `requireBgzfEof`".to_string(),
                        ));
                    }
                    require_bgzf_eof = Some(p.parse_bool("requireBgzfEof")?);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(b',') => p.pos += 1,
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
            "unexpected trailing bytes after config JSON object".to_string(),
        ));
    }

    let defaults = Config::default();
    let cfg = Config {
        base: base.unwrap_or(defaults.base),
        mod_codes: mod_codes.unwrap_or(defaults.mod_codes),
        min_mapq: min_mapq.unwrap_or(defaults.min_mapq),
        primary_only: primary_only.unwrap_or(defaults.primary_only),
        min_mod_prob_byte: min_mod_prob_byte.unwrap_or(defaults.min_mod_prob_byte),
        max_unmod_prob_byte: max_unmod_prob_byte.unwrap_or(defaults.max_unmod_prob_byte),
        min_valid_cov: min_valid_cov.unwrap_or(defaults.min_valid_cov),
        require_bgzf_eof: require_bgzf_eof.unwrap_or(defaults.require_bgzf_eof),
    };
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

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` in config JSON",
                expected as char
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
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
                            "unterminated escape in config string".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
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
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".to_string(),
                    ));
                }
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in config string".to_string())
                    })?;
                    let ch = rest.chars().next().ok_or_else(|| {
                        Error::InvalidConfig("unexpected end of config string".to_string())
                    })?;
                    self.pos = start + ch.len_utf8();
                    out.push(ch);
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config JSON".to_string(),
        ))
    }

    fn parse_string_array(&mut self, field: &str) -> Result<Vec<String>, Error> {
        if self.peek() != Some(b'[') {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an array of strings"
            )));
        }
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(items);
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` entries must be strings"
                )));
            }
            items.push(self.parse_string()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(items);
                }
                _ => {
                    return Err(Error::InvalidConfig(format!(
                        "expected `,` or `]` in `{field}` array"
                    )));
                }
            }
        }
    }

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        let rest = &self.bytes[self.pos..];
        if rest.starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if rest.starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "`{field}` must be a boolean (`true` or `false`)"
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    return Err(Error::InvalidConfig(format!(
                        "`{field}` must not have leading zeros"
                    )));
                }
            }
            Some(b'1'..=b'9') => {
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` must be a non-negative integer"
                )));
            }
        }
        // Reject fractional or exponent suffixes (e.g. `1.5`, `1e2`).
        if self.peek().is_some_and(|b| matches!(b, b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an exact integer (no decimals or exponents)"
            )));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig(format!("invalid integer for `{field}`")))?;
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("`{field}` integer out of range")))
    }

    fn parse_u8(&mut self, field: &str) -> Result<u8, Error> {
        let val = self.parse_u64(field)?;
        u8::try_from(val)
            .map_err(|_| Error::InvalidConfig(format!("`{field}` must be an integer in 0..=255")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_round_half_to_even_fraction_formatting() {
        assert_eq!(format_mod_fraction(0, 1), "0.000000");
        assert_eq!(format_mod_fraction(1, 1), "1.000000");
        assert_eq!(format_mod_fraction(3, 4), "0.750000");
        assert_eq!(format_mod_fraction(1, 3), "0.333333");
        assert_eq!(format_mod_fraction(2, 3), "0.666667");
        // Halfway ties round to even last digit:
        assert_eq!(format_mod_fraction(1, 2_000_000), "0.000000");
        assert_eq!(format_mod_fraction(3, 2_000_000), "0.000002");
        assert_eq!(format_mod_fraction(5, 2_000_000), "0.000002");
        assert_eq!(format_mod_fraction(7, 2_000_000), "0.000004");
        assert_eq!(format_mod_fraction(1_999_999, 2_000_000), "1.000000");
    }

    #[test]
    fn parse_config_defaults_overrides_and_rejects_invalid() {
        assert_eq!(parse_config(b"{}").unwrap(), Config::default());

        let custom = parse_config(
            br#"{
                "base": "A",
                "modCodes": ["a", "m"],
                "minMapq": 20,
                "primaryOnly": false,
                "minModProbByte": 192,
                "maxUnmodProbByte": 63,
                "minValidCov": 5,
                "requireBgzfEof": true
            }"#,
        )
        .unwrap();
        assert_eq!(
            custom,
            Config {
                base: CanonicalBase::A,
                mod_codes: vec![b'a', b'm'],
                min_mapq: 20,
                primary_only: false,
                min_mod_prob_byte: 192,
                max_unmod_prob_byte: 63,
                min_valid_cov: 5,
                require_bgzf_eof: true,
            }
        );

        for bad in [
            b"" as &[u8],
            b"[]",
            b"{\"unknown\":true}",
            b"{\"base\":\"U\"}",
            b"{\"base\":\"c\"}",
            b"{\"modCodes\":[]}",
            b"{\"modCodes\":[\"m\",\"m\"]}",
            b"{\"modCodes\":[\"mh\"]}",
            b"{\"modCodes\":[\"1\"]}",
            b"{\"modCodes\":[1]}",
            b"{\"minMapq\":256}",
            b"{\"minMapq\":-1}",
            b"{\"minMapq\":10.5}",
            b"{\"minModProbByte\":128,\"maxUnmodProbByte\":128}",
            b"{\"minModProbByte\":100,\"maxUnmodProbByte\":120}",
            b"{\"minValidCov\":0}",
            b"{\"primaryOnly\":\"true\"}",
            b"{\"requireBgzfEof\":true,\"requireBgzfEof\":false}",
            b"{} trailing",
        ] {
            let err = parse_config(bad).unwrap_err();
            assert_eq!(
                err.exit_code(),
                3,
                "expected exit 3 for {}",
                String::from_utf8_lossy(bad)
            );
            assert_eq!(err.kind_name(), "invalid_config");
        }
    }
}
