//! Moonwater Microtool: `moonwater.redact`
//! Version: `1.0.0`
//! Contract: `specs/tools/redact-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio`, `moonwater-bedio`, `moonwater-vcfio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `input` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `preserving`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! Privacy disclaimer: `moonwater.redact` is a deterministic, grammar-preserving
//! non-cryptographic scrambler for safely sharing structural bug reproducers. It
//! is NOT a cryptographic encryption tool and NOT a legal HIPAA Safe Harbor or
//! GDPR anonymization certification (`scientificValidation: "not-provided"`).
//!
//! # Example
//!
//! ```
//! use moonwater_redact::{redact, Config, Format, Limits};
//!
//! let fastq: &[u8] = b"@PATIENT_JANE_DOE/1 MRN=998877\nACGTN\n+\nIIIII\n";
//! let config = Config::new(Format::Fastq, 42);
//! let mut out = Vec::new();
//! let report = redact(fastq, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_processed, 1);
//! let text = std::str::from_utf8(&out).unwrap();
//! assert!(text.starts_with("@read_000001/1\n"));
//! assert!(!text.contains("PATIENT_JANE_DOE"));
//! assert!(!text.contains("998877"));
//! # Ok::<(), moonwater_redact::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read, Write};
use std::sync::{Arc, Mutex};

use moonwater_bedio::{
    write_bed3, BedReader, BedRecord, Error as BedIoError, ErrorKind as BedIoErrorKind,
    Limits as BedIoLimits,
};
use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastaWriter,
    FastqReader, FastqRecord, FastqWriter, Format as PushFormat, LineWidth, PushSeqDecoder,
    PushSeqError, ReaderLimits, Record as PushRecord,
};
use moonwater_vcfio::{
    Error as VcfIoError, ErrorKind as VcfIoErrorKind, Limits as VcfIoLimits, VcfHeader, VcfReader,
    VcfRecord,
};

/// Explicit input and output genomics format (never auto-detected).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fasta,
    Fastq,
    Bed,
    Vcf,
}

impl Format {
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Fasta => "fasta",
            Format::Fastq => "fastq",
            Format::Bed => "bed",
            Format::Vcf => "vcf",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "fasta" => Ok(Format::Fasta),
            "fastq" => Ok(Format::Fastq),
            "bed" => Ok(Format::Bed),
            "vcf" => Ok(Format::Vcf),
            other => Err(Error::InvalidConfig(format!(
                "unsupported format `{other}`; expected `fasta`, `fastq`, `bed`, or `vcf`"
            ))),
        }
    }
}

/// FASTQ quality-score redaction policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualitiesPolicy {
    /// Preserve original quality bytes verbatim.
    Keep,
    /// Deterministically replace each quality byte with Phred+33 ASCII `33..=73` (`!`..`I`).
    Scramble,
}

impl QualitiesPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            QualitiesPolicy::Keep => "keep",
            QualitiesPolicy::Scramble => "scramble",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "keep" => Ok(QualitiesPolicy::Keep),
            "scramble" => Ok(QualitiesPolicy::Scramble),
            other => Err(Error::InvalidConfig(format!(
                "unsupported qualities `{other}`; expected `keep` or `scramble`"
            ))),
        }
    }
}

/// Contig / chromosome naming policy for BED and VCF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromPolicy {
    /// Preserve contig names verbatim (keeps contig-mismatch reproducers intact).
    Keep,
    /// Deterministically map distinct contigs in order of first appearance to `contig_1`, `contig_2`, ...
    Pseudonymize,
}

impl ChromPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChromPolicy::Keep => "keep",
            ChromPolicy::Pseudonymize => "pseudonymize",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "keep" => Ok(ChromPolicy::Keep),
            "pseudonymize" => Ok(ChromPolicy::Pseudonymize),
            other => Err(Error::InvalidConfig(format!(
                "unsupported chromPolicy `{other}`; expected `keep` or `pseudonymize`"
            ))),
        }
    }
}

/// Genomic coordinate shift policy for BED and VCF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinateShift {
    /// Add a deterministic per-contig offset `Δ_c` in `[1_000, 1_000_000]` derived from `(seed, original_chrom)`.
    RandomOffset,
    /// Preserve coordinates verbatim.
    None,
}

impl CoordinateShift {
    pub const fn as_str(self) -> &'static str {
        match self {
            CoordinateShift::RandomOffset => "random_offset",
            CoordinateShift::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "random_offset" => Ok(CoordinateShift::RandomOffset),
            "none" => Ok(CoordinateShift::None),
            other => Err(Error::InvalidConfig(format!(
                "unsupported coordinateShift `{other}`; expected `random_offset` or `none`"
            ))),
        }
    }
}

/// VCF `INFO` column redaction policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoPolicy {
    /// Replace `INFO` with `.` and strip all `##INFO` meta-lines.
    Clear,
    /// Preserve `INFO` flag/key names with redacted typed placeholders (`1`, `1.0`, `X`, `redacted`, `.`).
    PreserveShape,
}

impl InfoPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            InfoPolicy::Clear => "clear",
            InfoPolicy::PreserveShape => "preserve_shape",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "clear" => Ok(InfoPolicy::Clear),
            "preserve_shape" => Ok(InfoPolicy::PreserveShape),
            other => Err(Error::InvalidConfig(format!(
                "unsupported infoPolicy `{other}`; expected `clear` or `preserve_shape`"
            ))),
        }
    }
}

/// Scientific configuration for `moonwater.redact` v1.0.0.
///
/// `format` and `seed` are required explicit choices (zero auto-detection and
/// zero ambient randomness).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    pub seed: u64,
    pub qualities: QualitiesPolicy,
    pub preserve_mate_suffix: bool,
    pub chrom_policy: ChromPolicy,
    pub coordinate_shift: CoordinateShift,
    pub info_policy: InfoPolicy,
}

impl Config {
    /// Construct a configuration with explicit `format` and `seed` and documented defaults.
    pub const fn new(format: Format, seed: u64) -> Self {
        Self {
            format,
            seed,
            qualities: QualitiesPolicy::Keep,
            preserve_mate_suffix: true,
            chrom_policy: ChromPolicy::Keep,
            coordinate_shift: CoordinateShift::RandomOffset,
            info_policy: InfoPolicy::Clear,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6).
///
/// Bound memory and stream length without altering valid scientific outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single FASTA/FASTQ record by `moonwater-seqio`.
    pub max_record_bytes: usize,
    /// Maximum line length in bytes for BED and VCF readers.
    pub max_line_bytes: usize,
    /// Maximum records processed across any format.
    pub max_records: usize,
}

impl Limits {
    /// Default single FASTA/FASTQ record limit (1 GiB, matching `moonwater-seqio`).
    pub const DEFAULT_MAX_RECORD_BYTES: usize = ReaderLimits::DEFAULT_MAX_RECORD_BYTES;
    /// Default BED/VCF line length limit (1 MiB).
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    /// Default record cap (50,000,000 records).
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;

    pub const fn new(max_record_bytes: usize, max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_record_bytes,
            max_line_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_MAX_RECORD_BYTES,
            Self::DEFAULT_MAX_LINE_BYTES,
            Self::DEFAULT_MAX_RECORDS,
        )
    }
}

/// Exact accounting report returned alongside the redacted byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RedactReport {
    pub records_processed: u64,
}

/// Structured, PHI-safe error returned by `moonwater.redact`.
///
/// Never echoes raw sequence bytes, read IDs, quality scores, contig names,
/// variant IDs, INFO values, or genotype payloads.
#[derive(Debug)]
pub enum Error {
    /// Invalid scientific configuration JSON or parameters.
    InvalidConfig(String),
    /// Malformed or compressed FASTA/FASTQ input, record limit, or I/O error.
    SeqIo(SeqIoError),
    /// Malformed or compressed BED input, line/record limit, or I/O error.
    BedIo(BedIoError),
    /// Malformed or compressed VCF 4.x input, line/record limit, or I/O error.
    VcfIo(VcfIoError),
    /// Input exceeded `Limits::max_records`.
    TooManyRecords { limit: usize },
    /// Adding deterministic coordinate offset overflowed `u64`.
    CoordinateOverflow {
        line: Option<u64>,
        record: Option<u64>,
    },
    /// Host I/O error while writing redacted output.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution limit or arithmetic overflow.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::TooManyRecords { .. } | Error::CoordinateOverflow { .. } => true,
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            Error::BedIo(err) => matches!(
                err.kind(),
                BedIoErrorKind::LineTooLong { .. } | BedIoErrorKind::TooManyRecords { .. }
            ),
            Error::VcfIo(err) => matches!(
                err.kind(),
                VcfIoErrorKind::LineTooLong { .. }
                    | VcfIoErrorKind::TooManyRecords { .. }
                    | VcfIoErrorKind::HeaderTooLarge { .. }
            ),
            Error::InvalidConfig(_) | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::BedIo(err) => write!(f, "{err}"),
            Error::VcfIo(err) => write!(f, "{err}"),
            Error::TooManyRecords { limit } => {
                write!(f, "input exceeded the {limit}-record limit")
            }
            Error::CoordinateOverflow { line, record } => {
                write!(f, "coordinate shift overflowed u64")?;
                if let Some(l) = line {
                    write!(f, " (line {l})")?;
                }
                if let Some(r) = record {
                    write!(f, " (record {r})")?;
                }
                Ok(())
            }
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::BedIo(err) => Some(err),
            Error::VcfIo(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_)
            | Error::TooManyRecords { .. }
            | Error::CoordinateOverflow { .. } => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

impl From<BedIoError> for Error {
    fn from(err: BedIoError) -> Self {
        Error::BedIo(err)
    }
}

impl From<VcfIoError> for Error {
    fn from(err: VcfIoError) -> Self {
        Error::VcfIo(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

/// Exact bit-for-bit 64-bit SplitMix64 PRNG (`specs/tools/redact-v1.md` §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Initialize SplitMix64 with an explicit 64-bit seed.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Advance the generator and return the next 64-bit pseudorandom word.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Compute the exact deterministic per-contig positive coordinate offset `Δ_c`
/// in `[1_000, 1_000_000]` from `(seed, original_chrom)` (`specs/tools/redact-v1.md` §4).
///
/// Using the original contig name ensures BED and VCF files redacted separately
/// with the same `seed` receive identical offsets on shared contigs.
pub fn contig_offset(seed: u64, chrom: &str) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xCBF2_9CE4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;
    let mut h = FNV_OFFSET_BASIS ^ seed;
    for &b in chrom.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    let mut rng = SplitMix64::new(h);
    1_000 + (rng.next_u64() % 999_001)
}

const UPPER_DNA: [u8; 4] = *b"ACGT";
const LOWER_DNA: [u8; 4] = *b"acgt";
const UPPER_RNA: [u8; 4] = *b"ACGU";
const LOWER_RNA: [u8; 4] = *b"acgu";
const UPPER_IUPAC: [u8; 10] = *b"RYSWKMBDHV";
const LOWER_IUPAC: [u8; 10] = *b"ryswkmbdhv";

#[inline]
fn scramble_base(byte: u8, rng: &mut SplitMix64) -> u8 {
    match byte {
        b'A' | b'C' | b'G' | b'T' => UPPER_DNA[(rng.next_u64() % 4) as usize],
        b'a' | b'c' | b'g' | b't' => LOWER_DNA[(rng.next_u64() % 4) as usize],
        b'U' => UPPER_RNA[(rng.next_u64() % 4) as usize],
        b'u' => LOWER_RNA[(rng.next_u64() % 4) as usize],
        b'N' | b'n' => byte,
        b'R' | b'Y' | b'S' | b'W' | b'K' | b'M' | b'B' | b'D' | b'H' | b'V' => {
            UPPER_IUPAC[(rng.next_u64() % 10) as usize]
        }
        b'r' | b'y' | b's' | b'w' | b'k' | b'm' | b'b' | b'd' | b'h' | b'v' => {
            LOWER_IUPAC[(rng.next_u64() % 10) as usize]
        }
        other => other,
    }
}

fn scramble_sequence_in_place(seq: &mut [u8], rng: &mut SplitMix64) {
    for b in seq.iter_mut() {
        *b = scramble_base(*b, rng);
    }
}

fn scramble_sequence_into(src: &[u8], dst: &mut Vec<u8>, rng: &mut SplitMix64) {
    dst.clear();
    dst.reserve(src.len());
    for &b in src {
        dst.push(scramble_base(b, rng));
    }
}

fn detect_mate_suffix(header: &[u8]) -> Option<u8> {
    let (id, desc) = match header.iter().position(|&b| b == b' ' || b == b'\t') {
        Some(i) => (&header[..i], Some(&header[i + 1..])),
        None => (header, None),
    };
    if id.ends_with(b"/1") {
        return Some(b'1');
    }
    if id.ends_with(b"/2") {
        return Some(b'2');
    }
    if let Some(d) = desc {
        let start = d
            .iter()
            .position(|&b| b != b' ' && b != b'\t')
            .unwrap_or(d.len());
        let trimmed = &d[start..];
        if trimmed.starts_with(b"1:") {
            return Some(b'1');
        }
        if trimmed.starts_with(b"2:") {
            return Some(b'2');
        }
    }
    None
}

fn format_seq_header(
    out: &mut String,
    prefix: &str,
    index_1based: u64,
    orig_header: &[u8],
    preserve_mate: bool,
) {
    out.clear();
    let _ = write!(out, "{prefix}_{index_1based:06}");
    if preserve_mate {
        if let Some(mate) = detect_mate_suffix(orig_header) {
            out.push('/');
            out.push(mate as char);
        }
    }
}

struct ChromMapper {
    policy: ChromPolicy,
    map: HashMap<String, String>,
    next_id: u64,
}

impl ChromMapper {
    fn new(policy: ChromPolicy) -> Self {
        Self {
            policy,
            map: HashMap::new(),
            next_id: 1,
        }
    }

    fn map_chrom<'a>(&'a mut self, orig: &'a str) -> &'a str {
        match self.policy {
            ChromPolicy::Keep => orig,
            ChromPolicy::Pseudonymize => {
                if !self.map.contains_key(orig) {
                    let alias = format!("contig_{}", self.next_id);
                    self.next_id += 1;
                    self.map.insert(orig.to_string(), alias);
                }
                self.map.get(orig).map(String::as_str).unwrap_or(orig)
            }
        }
    }
}

/// Stream-redact plain-text FASTA, FASTQ, BED3+, or VCF 4.x input deterministically.
pub fn redact<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RedactReport, Error> {
    match config.format {
        Format::Fasta => redact_fasta(reader, writer, config, limits),
        Format::Fastq => redact_fastq(reader, writer, config, limits),
        Format::Bed => redact_bed(reader, writer, config, limits),
        Format::Vcf => redact_vcf(reader, writer, config, limits),
    }
}

fn redact_fasta<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RedactReport, Error> {
    let seq_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut fa_reader = FastaReader::with_limits(reader, seq_limits);
    let mut fa_writer = FastaWriter::new(writer, LineWidth::Unwrapped);
    let mut rng = SplitMix64::new(config.seed);
    let mut rec = FastaRecord::default();
    let mut header_buf = String::with_capacity(32);
    let mut count: u64 = 0;

    while fa_reader.read_record(&mut rec)? {
        if count >= limits.max_records as u64 {
            return Err(Error::TooManyRecords {
                limit: limits.max_records,
            });
        }
        count += 1;
        format_seq_header(
            &mut header_buf,
            "seq",
            count,
            &rec.header,
            config.preserve_mate_suffix,
        );
        scramble_sequence_in_place(&mut rec.seq, &mut rng);
        fa_writer.write_record(header_buf.as_bytes(), &rec.seq)?;
    }

    fa_writer.flush()?;
    Ok(RedactReport {
        records_processed: count,
    })
}

fn redact_fastq<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RedactReport, Error> {
    let seq_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut fq_reader = FastqReader::with_limits(reader, seq_limits);
    let mut fq_writer = FastqWriter::new(writer);
    let mut rng = SplitMix64::new(config.seed);
    let mut rec = FastqRecord::default();
    let mut header_buf = String::with_capacity(32);
    let mut count: u64 = 0;

    while fq_reader.read_record(&mut rec)? {
        if count >= limits.max_records as u64 {
            return Err(Error::TooManyRecords {
                limit: limits.max_records,
            });
        }
        count += 1;
        format_seq_header(
            &mut header_buf,
            "read",
            count,
            &rec.header,
            config.preserve_mate_suffix,
        );
        scramble_sequence_in_place(&mut rec.seq, &mut rng);
        if config.qualities == QualitiesPolicy::Scramble {
            for q in rec.qual.iter_mut() {
                *q = 33 + (rng.next_u64() % 41) as u8;
            }
        }
        fq_writer.write_record(header_buf.as_bytes(), &rec.seq, &rec.qual)?;
    }

    fq_writer.flush()?;
    Ok(RedactReport {
        records_processed: count,
    })
}

fn redact_bed_record<W: Write>(
    rec: &BedRecord,
    line_no: Option<u64>,
    config: &Config,
    chroms: &mut ChromMapper,
    count: &mut u64,
    writer: &mut W,
) -> Result<(), Error> {
    let rec_idx = Some(*count);
    let (out_start, out_end) = match config.coordinate_shift {
        CoordinateShift::None => (rec.start, rec.end),
        CoordinateShift::RandomOffset => {
            let delta = contig_offset(config.seed, &rec.chrom);
            let s = rec
                .start
                .checked_add(delta)
                .ok_or(Error::CoordinateOverflow {
                    line: line_no,
                    record: rec_idx,
                })?;
            let e = rec
                .end
                .checked_add(delta)
                .ok_or(Error::CoordinateOverflow {
                    line: line_no,
                    record: rec_idx,
                })?;
            (s, e)
        }
    };
    let out_chrom = chroms.map_chrom(&rec.chrom);
    write_bed3(writer, out_chrom, out_start, out_end)?;
    *count += 1;
    Ok(())
}

fn redact_bed<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RedactReport, Error> {
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut bed_reader = BedReader::with_limits(reader, bed_limits);
    let mut chroms = ChromMapper::new(config.chrom_policy);
    let mut rec = BedRecord::default();
    let mut count: u64 = 0;

    while bed_reader.read_record(&mut rec)? {
        let line_no = Some(bed_reader.lines_read());
        redact_bed_record(&rec, line_no, config, &mut chroms, &mut count, &mut writer)?;
    }

    writer.flush()?;
    Ok(RedactReport {
        records_processed: count,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InfoType {
    Integer,
    Float,
    Flag,
    Character,
    String,
}

impl InfoType {
    const fn as_str(self) -> &'static str {
        match self {
            InfoType::Integer => "Integer",
            InfoType::Float => "Float",
            InfoType::Flag => "Flag",
            InfoType::Character => "Character",
            InfoType::String => "String",
        }
    }

    fn parse(raw: &str) -> Self {
        match raw {
            "Integer" => InfoType::Integer,
            "Float" => InfoType::Float,
            "Flag" => InfoType::Flag,
            "Character" => InfoType::Character,
            _ => InfoType::String,
        }
    }
}

fn is_valid_meta_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| (0x21..=0x7E).contains(&b) && !matches!(b, b',' | b'>' | b'=' | b';' | b'"'))
}

fn parse_meta_kv(inner: &str) -> Vec<(&str, &str)> {
    let mut pairs = Vec::new();
    let bytes = inner.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_quotes = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b',' {
            if let Some((k, v)) = inner[start..i].split_once('=') {
                pairs.push((k, v));
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        if let Some((k, v)) = inner[start..].split_once('=') {
            pairs.push((k, v));
        }
    }
    pairs
}

fn parse_u64_decimal(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn is_ascii_integer(s: &str) -> bool {
    let rest = s.strip_prefix('-').unwrap_or(s);
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

fn is_ascii_float(s: &str) -> bool {
    let rest = s.strip_prefix('-').unwrap_or(s);
    if rest.is_empty() {
        return false;
    }
    let bytes = rest.as_bytes();
    let mut idx = 0usize;
    let mut int_digits = 0usize;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        int_digits += 1;
        idx += 1;
    }
    let mut has_dot = false;
    let mut frac_digits = 0usize;
    if idx < bytes.len() && bytes[idx] == b'.' {
        has_dot = true;
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            frac_digits += 1;
            idx += 1;
        }
    }
    if int_digits == 0 && frac_digits == 0 {
        return false;
    }
    let mut has_exp = false;
    if idx < bytes.len() && (bytes[idx] == b'e' || bytes[idx] == b'E') {
        has_exp = true;
        idx += 1;
        if idx < bytes.len() && (bytes[idx] == b'+' || bytes[idx] == b'-') {
            idx += 1;
        }
        let exp_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == exp_start {
            return false;
        }
    }
    idx == bytes.len() && (has_dot || has_exp)
}

fn is_standard_symbolic_allele(alt: &str) -> bool {
    matches!(
        alt,
        "<DEL>" | "<INS>" | "<DUP>" | "<INV>" | "<CNV>" | "<BND>" | "<NON_REF>" | "<*>"
    )
}

fn cycle_base_for_collision(byte: u8) -> Option<u8> {
    match byte {
        b'A' => Some(b'C'),
        b'C' => Some(b'G'),
        b'G' => Some(b'T'),
        b'T' => Some(b'A'),
        b'U' => Some(b'A'),
        b'a' => Some(b'c'),
        b'c' => Some(b'g'),
        b'g' => Some(b't'),
        b't' => Some(b'a'),
        b'u' => Some(b'a'),
        _ => None,
    }
}

fn redact_breakend(
    alt: &str,
    out: &mut String,
    chroms: &mut ChromMapper,
    config: &Config,
    rng: &mut SplitMix64,
    line_no: Option<u64>,
    rec_idx: Option<u64>,
) -> Result<(), Error> {
    let bytes = alt.as_bytes();
    let first = bytes.iter().position(|&b| b == b'[' || b == b']');
    let Some(i) = first else {
        out.push_str("<BND>");
        return Ok(());
    };
    let delim = bytes[i];
    let second = bytes[i + 1..].iter().position(|&b| b == delim);
    let Some(rel_j) = second else {
        out.push_str("<BND>");
        return Ok(());
    };
    let j = i + 1 + rel_j;
    let has_extra_bracket = bytes[i + 1..j].iter().any(|&b| b == b'[' || b == b']')
        || bytes[j + 1..].iter().any(|&b| b == b'[' || b == b']');
    if has_extra_bracket {
        out.push_str("<BND>");
        return Ok(());
    }
    let inner = &alt[i + 1..j];
    let Some((mate_chrom, mate_pos_str)) = inner.rsplit_once(':') else {
        out.push_str("<BND>");
        return Ok(());
    };
    let Some(mate_pos) = parse_u64_decimal(mate_pos_str).filter(|&p| p >= 1) else {
        out.push_str("<BND>");
        return Ok(());
    };
    if mate_chrom.is_empty() {
        out.push_str("<BND>");
        return Ok(());
    }

    let shifted_pos = match config.coordinate_shift {
        CoordinateShift::None => mate_pos,
        CoordinateShift::RandomOffset => {
            let delta = contig_offset(config.seed, mate_chrom);
            mate_pos
                .checked_add(delta)
                .ok_or(Error::CoordinateOverflow {
                    line: line_no,
                    record: rec_idx,
                })?
        }
    };

    for &b in &bytes[..i] {
        out.push(scramble_base(b, rng) as char);
    }
    out.push(delim as char);
    let mapped_mate = chroms.map_chrom(mate_chrom);
    out.push_str(mapped_mate);
    out.push(':');
    let _ = write!(out, "{shifted_pos}");
    out.push(delim as char);
    for &b in &bytes[j + 1..] {
        out.push(scramble_base(b, rng) as char);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn redact_alt_field(
    alt_raw: &str,
    new_ref: &[u8],
    out: &mut String,
    scratch: &mut Vec<u8>,
    chroms: &mut ChromMapper,
    config: &Config,
    rng: &mut SplitMix64,
    line_no: Option<u64>,
    rec_idx: Option<u64>,
) -> Result<(), Error> {
    out.clear();
    if alt_raw == "." {
        out.push('.');
        return Ok(());
    }
    for (idx, allele) in alt_raw.split(',').enumerate() {
        if idx > 0 {
            out.push(',');
        }
        if allele == "." || allele == "*" {
            out.push_str(allele);
        } else if allele.starts_with('<') && allele.ends_with('>') {
            if is_standard_symbolic_allele(allele) {
                out.push_str(allele);
            } else {
                out.push_str("<SYM>");
            }
        } else if allele.contains('[') || allele.contains(']') {
            redact_breakend(allele, out, chroms, config, rng, line_no, rec_idx)?;
        } else {
            scramble_sequence_into(allele.as_bytes(), scratch, rng);
            if scratch.len() == new_ref.len() && scratch.eq_ignore_ascii_case(new_ref) {
                for b in scratch.iter_mut().rev() {
                    if let Some(next) = cycle_base_for_collision(*b) {
                        *b = next;
                        break;
                    }
                }
            }
            for &b in scratch.iter() {
                out.push(b as char);
            }
        }
    }
    Ok(())
}

fn redact_info_field(
    raw_info: &[u8],
    policy: InfoPolicy,
    info_types: &HashMap<String, InfoType>,
    out: &mut String,
) {
    out.clear();
    if policy == InfoPolicy::Clear || raw_info == b"." {
        out.push('.');
        return;
    }
    let Ok(info_str) = std::str::from_utf8(raw_info) else {
        out.push('.');
        return;
    };
    let mut emitted = 0usize;
    for entry in info_str.split(';') {
        if entry.is_empty() {
            continue;
        }
        if emitted > 0 {
            out.push(';');
        }
        emitted += 1;
        match entry.split_once('=') {
            None => {
                if is_valid_meta_token(entry) {
                    out.push_str(entry);
                } else {
                    out.push_str("KEY");
                }
            }
            Some((key, val)) => {
                let clean_key = if is_valid_meta_token(key) { key } else { "KEY" };
                out.push_str(clean_key);
                out.push('=');
                let declared = info_types.get(clean_key).copied();
                for (vi, sub) in val.split(',').enumerate() {
                    if vi > 0 {
                        out.push(',');
                    }
                    if sub == "." {
                        out.push('.');
                    } else {
                        let placeholder = match declared {
                            Some(InfoType::Integer) => "1",
                            Some(InfoType::Float) => "1.0",
                            Some(InfoType::Character) => "X",
                            Some(InfoType::String) | Some(InfoType::Flag) => "redacted",
                            None => {
                                if is_ascii_integer(sub) {
                                    "1"
                                } else if is_ascii_float(sub) {
                                    "1.0"
                                } else {
                                    "redacted"
                                }
                            }
                        };
                        out.push_str(placeholder);
                    }
                }
            }
        }
    }
    if emitted == 0 {
        out.push('.');
    }
}

fn redact_gt(gt_raw: &[u8], num_alleles: u64, rng: &mut SplitMix64, out: &mut String) {
    out.clear();
    if gt_raw.is_empty() {
        out.push('.');
        return;
    }
    let mut start = 0usize;
    for (i, &b) in gt_raw.iter().enumerate() {
        if b == b'/' || b == b'|' {
            emit_gt_allele(&gt_raw[start..i], num_alleles, rng, out);
            out.push(b as char);
            start = i + 1;
        }
    }
    emit_gt_allele(&gt_raw[start..], num_alleles, rng, out);
}

fn emit_gt_allele(token: &[u8], num_alleles: u64, rng: &mut SplitMix64, out: &mut String) {
    if token.is_empty() || token == b"." {
        out.push('.');
    } else {
        let allele = rng.next_u64() % num_alleles;
        let _ = write!(out, "{allele}");
    }
}

struct VcfRedactScratch {
    ref_buf: Vec<u8>,
    alt_scratch: Vec<u8>,
    alt_out: String,
    info_out: String,
    gt_out: String,
    col_ranges: Vec<(usize, usize)>,
}

impl VcfRedactScratch {
    fn with_columns(column_count: usize) -> Self {
        Self {
            ref_buf: Vec::with_capacity(64),
            alt_scratch: Vec::with_capacity(64),
            alt_out: String::with_capacity(64),
            info_out: String::with_capacity(64),
            gt_out: String::with_capacity(16),
            col_ranges: Vec::with_capacity(column_count),
        }
    }
}

fn emit_sanitized_vcf_header<W: Write>(
    header: &VcfHeader,
    config: &Config,
    chroms: &mut ChromMapper,
    info_types: &mut HashMap<String, InfoType>,
    writer: &mut W,
) -> Result<(), Error> {
    let mut seen_filters: HashSet<String> = HashSet::new();
    let mut seen_infos: HashSet<String> = HashSet::new();

    // 1. Emit sanitized VCFv4.2 meta-information headers.
    writer.write_all(b"##fileformat=VCFv4.2\n")?;

    let column_count = header.column_count;
    let sample_count = header.sample_count;

    for (line_idx, raw_line) in header.header_lines.iter().enumerate() {
        let Ok(line_str) = std::str::from_utf8(raw_line) else {
            continue;
        };
        if let Some(rest) = line_str.strip_prefix("##contig=<") {
            if let Some(inner) = rest.strip_suffix('>') {
                let kvs = parse_meta_kv(inner);
                let id = kvs.iter().find(|(k, _)| *k == "ID").map(|(_, v)| *v);
                if let Some(orig_id) = id.filter(|s| is_valid_meta_token(s)) {
                    let length_raw = kvs.iter().find(|(k, _)| *k == "length").map(|(_, v)| *v);
                    let shifted_len = if let Some(len_str) = length_raw {
                        if let Some(len_val) = parse_u64_decimal(len_str) {
                            let new_len = match config.coordinate_shift {
                                CoordinateShift::None => len_val,
                                CoordinateShift::RandomOffset => {
                                    let delta = contig_offset(config.seed, orig_id);
                                    len_val
                                        .checked_add(delta)
                                        .ok_or(Error::CoordinateOverflow {
                                            line: Some((line_idx + 1) as u64),
                                            record: None,
                                        })?
                                }
                            };
                            Some(new_len)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let mapped = chroms.map_chrom(orig_id);
                    if let Some(len_val) = shifted_len {
                        writeln!(writer, "##contig=<ID={mapped},length={len_val}>")?;
                    } else {
                        writeln!(writer, "##contig=<ID={mapped}>")?;
                    }
                }
            }
        } else if let Some(rest) = line_str.strip_prefix("##FILTER=<") {
            if let Some(inner) = rest.strip_suffix('>') {
                let kvs = parse_meta_kv(inner);
                let id = kvs.iter().find(|(k, _)| *k == "ID").map(|(_, v)| *v);
                if let Some(filter_id) = id.filter(|s| is_valid_meta_token(s)) {
                    if seen_filters.insert(filter_id.to_string()) {
                        writeln!(
                            writer,
                            "##FILTER=<ID={filter_id},Description=\"Redacted filter\">"
                        )?;
                    }
                }
            }
        } else if config.info_policy == InfoPolicy::PreserveShape {
            if let Some(rest) = line_str.strip_prefix("##INFO=<") {
                if let Some(inner) = rest.strip_suffix('>') {
                    let kvs = parse_meta_kv(inner);
                    let id = kvs.iter().find(|(k, _)| *k == "ID").map(|(_, v)| *v);
                    if let Some(info_id) = id.filter(|s| is_valid_meta_token(s)) {
                        if seen_infos.insert(info_id.to_string()) {
                            let number = kvs
                                .iter()
                                .find(|(k, _)| *k == "Number")
                                .map(|(_, v)| *v)
                                .filter(|s| is_valid_meta_token(s))
                                .unwrap_or(".");
                            let ty = kvs
                                .iter()
                                .find(|(k, _)| *k == "Type")
                                .map(|(_, v)| InfoType::parse(v))
                                .unwrap_or(InfoType::String);
                            info_types.insert(info_id.to_string(), ty);
                            writeln!(
                                writer,
                                "##INFO=<ID={info_id},Number={number},Type={},Description=\"Redacted info\">",
                                ty.as_str()
                            )?;
                        }
                    }
                }
            }
        }
    }

    if column_count >= 9 {
        writer.write_all(b"##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n")?;
    }

    // 2. Emit anonymized #CHROM header line.
    writer.write_all(b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO")?;
    if column_count >= 9 {
        writer.write_all(b"\tFORMAT")?;
        for i in 1..=sample_count {
            write!(writer, "\tSAMPLE_{i:03}")?;
        }
    }
    writer.write_all(b"\n")?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn redact_vcf_record<W: Write>(
    rec: &VcfRecord,
    line: &[u8],
    line_no: Option<u64>,
    column_count: usize,
    config: &Config,
    chroms: &mut ChromMapper,
    info_types: &HashMap<String, InfoType>,
    rng: &mut SplitMix64,
    count: &mut u64,
    scratch: &mut VcfRedactScratch,
    writer: &mut W,
) -> Result<(), Error> {
    let rec_idx_0 = *count;
    *count += 1;

    scratch.col_ranges.clear();
    let mut col_start = 0usize;
    for (idx, &b) in line.iter().enumerate() {
        if b == b'\t' {
            scratch.col_ranges.push((col_start, idx));
            col_start = idx + 1;
        }
    }
    scratch.col_ranges.push((col_start, line.len()));

    let out_pos = match config.coordinate_shift {
        CoordinateShift::None => rec.pos,
        CoordinateShift::RandomOffset => {
            let delta = contig_offset(config.seed, &rec.chrom);
            rec.pos
                .checked_add(delta)
                .ok_or(Error::CoordinateOverflow {
                    line: line_no,
                    record: Some(rec_idx_0),
                })?
        }
    };

    // Scramble REF and ALT before borrowing `chroms` for writing.
    scramble_sequence_into(rec.ref_allele.as_bytes(), &mut scratch.ref_buf, rng);
    redact_alt_field(
        &rec.alt_raw,
        &scratch.ref_buf,
        &mut scratch.alt_out,
        &mut scratch.alt_scratch,
        chroms,
        config,
        rng,
        line_no,
        Some(rec_idx_0),
    )?;

    let out_chrom = chroms.map_chrom(&rec.chrom);

    write!(writer, "{out_chrom}\t{out_pos}\t")?;
    let id_col = &line[scratch.col_ranges[2].0..scratch.col_ranges[2].1];
    if id_col == b"." {
        writer.write_all(b".")?;
    } else {
        write!(writer, "var_{:06}", *count)?;
    }
    writer.write_all(b"\t")?;
    writer.write_all(&scratch.ref_buf)?;
    writer.write_all(b"\t")?;
    writer.write_all(scratch.alt_out.as_bytes())?;
    write!(writer, "\t{}\t{}\t", rec.qual, rec.filter)?;

    let info_col = &line[scratch.col_ranges[7].0..scratch.col_ranges[7].1];
    redact_info_field(
        info_col,
        config.info_policy,
        info_types,
        &mut scratch.info_out,
    );
    writer.write_all(scratch.info_out.as_bytes())?;

    if column_count >= 9 {
        writer.write_all(b"\tGT")?;
        let fmt_col = &line[scratch.col_ranges[8].0..scratch.col_ranges[8].1];
        let gt_idx = fmt_col.split(|&b| b == b':').position(|k| k == b"GT");
        let alt_count = if rec.alt_raw == "." {
            0u64
        } else {
            rec.alt_raw.split(',').count() as u64
        };
        let num_alleles = 1 + alt_count;
        for &(s, e) in &scratch.col_ranges[9..] {
            let sample_raw = &line[s..e];
            let gt_slice = gt_idx
                .and_then(|idx| sample_raw.split(|&b| b == b':').nth(idx))
                .unwrap_or(b".");
            redact_gt(gt_slice, num_alleles, rng, &mut scratch.gt_out);
            writer.write_all(b"\t")?;
            writer.write_all(scratch.gt_out.as_bytes())?;
        }
    }
    writer.write_all(b"\n")?;
    Ok(())
}

fn redact_vcf<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RedactReport, Error> {
    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    let mut chroms = ChromMapper::new(config.chrom_policy);
    let mut rng = SplitMix64::new(config.seed);
    let mut info_types: HashMap<String, InfoType> = HashMap::new();

    let column_count = vcf_reader.header().column_count;
    emit_sanitized_vcf_header(
        vcf_reader.header(),
        config,
        &mut chroms,
        &mut info_types,
        &mut writer,
    )?;

    // 3. Stream-redact data records.
    let mut rec = VcfRecord::default();
    let mut count: u64 = 0;
    let mut scratch = VcfRedactScratch::with_columns(column_count);

    while vcf_reader.read_record(&mut rec)? {
        let line_no = Some(vcf_reader.lines_read());
        redact_vcf_record(
            &rec,
            vcf_reader.last_line(),
            line_no,
            column_count,
            config,
            &mut chroms,
            &info_types,
            &mut rng,
            &mut count,
            &mut scratch,
            &mut writer,
        )?;
    }

    writer.flush()?;
    Ok(RedactReport {
        records_processed: count,
    })
}

const STREAM_MAGIC_LEN: usize = 6;

fn looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

fn is_valid_vcf_fileformat_line(trimmed: &[u8]) -> bool {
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
            let mut inbox = self.inbox.lock().expect("redact line feed poisoned");
            std::mem::swap(&mut self.local, &mut *inbox);
        }
        Ok(&self.local[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
    }
}

fn map_push_seq_error(err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(seq_err) => Error::SeqIo(seq_err),
        PushSeqError::Callback(err) => err,
    }
}

struct SeqRedactStream {
    config: Config,
    max_records: usize,
    decoder: PushSeqDecoder,
    rng: SplitMix64,
    count: u64,
    header_buf: String,
    seq_buf: Vec<u8>,
    qual_buf: Vec<u8>,
}

impl SeqRedactStream {
    fn new(config: Config, limits: &Limits, format: PushFormat) -> Self {
        let seq_limits = ReaderLimits::new(limits.max_record_bytes);
        Self {
            config,
            max_records: limits.max_records,
            decoder: PushSeqDecoder::with_limits(format, seq_limits),
            rng: SplitMix64::new(config.seed),
            count: 0,
            header_buf: String::with_capacity(32),
            seq_buf: Vec::new(),
            qual_buf: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_record(
        rec: &PushRecord,
        config: &Config,
        max_records: usize,
        rng: &mut SplitMix64,
        count: &mut u64,
        header_buf: &mut String,
        seq_buf: &mut Vec<u8>,
        qual_buf: &mut Vec<u8>,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        if *count >= max_records as u64 {
            return Err(Error::TooManyRecords { limit: max_records });
        }
        *count += 1;
        match rec {
            PushRecord::Fasta(r) => {
                format_seq_header(
                    header_buf,
                    "seq",
                    *count,
                    &r.header,
                    config.preserve_mate_suffix,
                );
                scramble_sequence_into(&r.seq, seq_buf, rng);
                let mut w = FastaWriter::new(out, LineWidth::Unwrapped);
                w.write_record(header_buf.as_bytes(), seq_buf)?;
            }
            PushRecord::Fastq(r) => {
                format_seq_header(
                    header_buf,
                    "read",
                    *count,
                    &r.header,
                    config.preserve_mate_suffix,
                );
                scramble_sequence_into(&r.seq, seq_buf, rng);
                let qual_slice: &[u8] = if config.qualities == QualitiesPolicy::Scramble {
                    qual_buf.clear();
                    qual_buf.reserve(r.qual.len());
                    for _ in 0..r.qual.len() {
                        qual_buf.push(33 + (rng.next_u64() % 41) as u8);
                    }
                    qual_buf.as_slice()
                } else {
                    r.qual.as_slice()
                };
                let mut w = FastqWriter::new(out);
                w.write_record(header_buf.as_bytes(), seq_buf, qual_slice)?;
            }
        }
        Ok(())
    }

    fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let max_records = self.max_records;
        let rng = &mut self.rng;
        let count = &mut self.count;
        let header_buf = &mut self.header_buf;
        let seq_buf = &mut self.seq_buf;
        let qual_buf = &mut self.qual_buf;
        self.decoder
            .push(chunk, &mut |rec| {
                Self::emit_record(
                    rec,
                    config,
                    max_records,
                    rng,
                    count,
                    header_buf,
                    seq_buf,
                    qual_buf,
                    out,
                )
            })
            .map_err(map_push_seq_error)
    }

    fn finish(mut self, out: &mut Vec<u8>) -> Result<RedactReport, Error> {
        let config = &self.config;
        let max_records = self.max_records;
        let rng = &mut self.rng;
        let count = &mut self.count;
        let header_buf = &mut self.header_buf;
        let seq_buf = &mut self.seq_buf;
        let qual_buf = &mut self.qual_buf;
        self.decoder
            .finish(&mut |rec| {
                Self::emit_record(
                    rec,
                    config,
                    max_records,
                    rng,
                    count,
                    header_buf,
                    seq_buf,
                    qual_buf,
                    out,
                )
            })
            .map_err(map_push_seq_error)?;
        Ok(RedactReport {
            records_processed: self.count,
        })
    }
}

struct BedRedactStream {
    config: Config,
    inbox: Arc<Mutex<Vec<u8>>>,
    reader: BedReader<SharedLineFeed>,
    record: BedRecord,
    max_line_bytes: usize,
    prefix: [u8; STREAM_MAGIC_LEN],
    prefix_len: usize,
    magic_checked: bool,
    pending_line: Vec<u8>,
    chroms: ChromMapper,
    count: u64,
}

impl BedRedactStream {
    fn new(config: Config, limits: &Limits) -> Self {
        let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let feed = SharedLineFeed::new(Arc::clone(&inbox));
        Self {
            config,
            inbox,
            reader: BedReader::with_limits(feed, bed_limits),
            record: BedRecord::default(),
            max_line_bytes: limits.max_line_bytes,
            prefix: [0u8; STREAM_MAGIC_LEN],
            prefix_len: 0,
            magic_checked: false,
            pending_line: Vec::new(),
            chroms: ChromMapper::new(config.chrom_policy),
            count: 0,
        }
    }

    fn drain(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        while self.reader.read_record(&mut self.record)? {
            let line_no = Some(self.reader.lines_read());
            redact_bed_record(
                &self.record,
                line_no,
                &self.config,
                &mut self.chroms,
                &mut self.count,
                out,
            )?;
        }
        Ok(())
    }

    fn feed_bytes(&mut self, bytes: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let max_line = self.max_line_bytes;
        let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
            {
                let mut buf = self.inbox.lock().expect("redact line feed poisoned");
                buf.extend_from_slice(&self.pending_line);
                buf.extend_from_slice(&bytes[..=last_nl]);
            }
            self.pending_line.clear();
            self.drain(out)?;
            &bytes[last_nl + 1..]
        } else {
            bytes
        };

        if !tail.is_empty() {
            let exceed = self
                .pending_line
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
                    .saturating_sub(self.pending_line.len())
                    .saturating_add(2)
                    .min(tail.len());
                {
                    let mut buf = self.inbox.lock().expect("redact line feed poisoned");
                    buf.extend_from_slice(&self.pending_line);
                    buf.extend_from_slice(&tail[..take]);
                }
                self.pending_line.clear();
                self.drain(out)?;
            } else {
                self.pending_line.extend_from_slice(tail);
            }
        }
        Ok(())
    }

    fn push(&mut self, mut chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if chunk.is_empty() {
            return Ok(());
        }
        if !self.magic_checked {
            let need = STREAM_MAGIC_LEN - self.prefix_len;
            let take = chunk.len().min(need);
            self.prefix[self.prefix_len..self.prefix_len + take].copy_from_slice(&chunk[..take]);
            self.prefix_len += take;
            chunk = &chunk[take..];
            if self.prefix_len < STREAM_MAGIC_LEN {
                return Ok(());
            }
            self.magic_checked = true;
            let pref = self.prefix;
            if looks_compressed(&pref) {
                {
                    let mut buf = self.inbox.lock().expect("redact line feed poisoned");
                    buf.extend_from_slice(&pref);
                }
                self.drain(out)?;
                return Ok(());
            }
            self.feed_bytes(&pref, out)?;
        }
        if !chunk.is_empty() {
            self.feed_bytes(chunk, out)?;
        }
        Ok(())
    }

    fn finish(mut self, out: &mut Vec<u8>) -> Result<RedactReport, Error> {
        if !self.magic_checked {
            self.magic_checked = true;
            if self.prefix_len > 0 {
                let len = self.prefix_len;
                let pref = self.prefix;
                {
                    let mut buf = self.inbox.lock().expect("redact line feed poisoned");
                    buf.extend_from_slice(&pref[..len]);
                }
                self.drain(out)?;
            }
        } else if !self.pending_line.is_empty() {
            {
                let mut buf = self.inbox.lock().expect("redact line feed poisoned");
                buf.extend_from_slice(&self.pending_line);
            }
            self.pending_line.clear();
            self.drain(out)?;
        }
        Ok(RedactReport {
            records_processed: self.count,
        })
    }
}

struct VcfRedactBody {
    inbox: Arc<Mutex<Vec<u8>>>,
    reader: VcfReader<SharedLineFeed>,
    record: VcfRecord,
    pending_line: Vec<u8>,
    column_count: usize,
    chroms: ChromMapper,
    info_types: HashMap<String, InfoType>,
    rng: SplitMix64,
    scratch: VcfRedactScratch,
}

enum VcfRedactPhase {
    Header {
        prefix: [u8; STREAM_MAGIC_LEN],
        prefix_len: usize,
        magic_checked: bool,
        seen_fileformat: bool,
        header_lines: usize,
        header_bytes: usize,
        header_buf: Vec<u8>,
        pending_line: Vec<u8>,
    },
    Body(Box<VcfRedactBody>),
    Done,
}

struct VcfRedactStream {
    config: Config,
    vcf_limits: VcfIoLimits,
    phase: VcfRedactPhase,
    count: u64,
}

impl VcfRedactStream {
    fn new(config: Config, limits: &Limits) -> Self {
        Self {
            config,
            vcf_limits: VcfIoLimits::new(limits.max_line_bytes, limits.max_records),
            phase: VcfRedactPhase::Header {
                prefix: [0u8; STREAM_MAGIC_LEN],
                prefix_len: 0,
                magic_checked: false,
                seen_fileformat: false,
                header_lines: 0,
                header_bytes: 0,
                header_buf: Vec::new(),
                pending_line: Vec::new(),
            },
            count: 0,
        }
    }

    fn drain_body_lines(
        body: &mut VcfRedactBody,
        config: &Config,
        count: &mut u64,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        while body.reader.read_record(&mut body.record)? {
            let line_no = Some(body.reader.lines_read());
            redact_vcf_record(
                &body.record,
                body.reader.last_line(),
                line_no,
                body.column_count,
                config,
                &mut body.chroms,
                &body.info_types,
                &mut body.rng,
                count,
                &mut body.scratch,
                out,
            )?;
        }
        Ok(())
    }

    fn push(&mut self, mut chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfRedactPhase::Done);
        match self.push_phase(phase, &mut chunk, out) {
            Ok(next_phase) => {
                self.phase = next_phase;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn push_phase(
        &mut self,
        mut phase: VcfRedactPhase,
        chunk: &mut &[u8],
        out: &mut Vec<u8>,
    ) -> Result<VcfRedactPhase, Error> {
        let max_line = self.vcf_limits.max_line_bytes;

        while !chunk.is_empty() {
            match &mut phase {
                VcfRedactPhase::Header {
                    prefix,
                    prefix_len,
                    magic_checked,
                    seen_fileformat,
                    header_lines,
                    header_bytes,
                    header_buf,
                    pending_line,
                } => {
                    let mut feed_prefix: Option<[u8; STREAM_MAGIC_LEN]> = None;
                    if !*magic_checked {
                        let need = STREAM_MAGIC_LEN - *prefix_len;
                        let take = chunk.len().min(need);
                        prefix[*prefix_len..*prefix_len + take].copy_from_slice(&chunk[..take]);
                        *prefix_len += take;
                        *chunk = &chunk[take..];
                        if *prefix_len < STREAM_MAGIC_LEN {
                            return Ok(phase);
                        }
                        if looks_compressed(prefix) {
                            let err = VcfReader::with_limits(&prefix[..], self.vcf_limits)
                                .err()
                                .expect("compressed magic must fail VcfReader");
                            return Err(Error::VcfIo(err));
                        }
                        *magic_checked = true;
                        feed_prefix = Some(*prefix);
                    }

                    let process_slice = |mut slice: &[u8],
                                         header_buf: &mut Vec<u8>,
                                         pending_line: &mut Vec<u8>,
                                         seen_fileformat: &mut bool,
                                         header_lines: &mut usize,
                                         header_bytes: &mut usize,
                                         out: &mut Vec<u8>|
                     -> Result<(usize, Option<Box<VcfRedactBody>>), Error> {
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
                                        let err = VcfReader::with_limits(
                                            &header_buf[..],
                                            self.vcf_limits,
                                        )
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
                                        let err = VcfReader::with_limits(
                                            &header_buf[..],
                                            self.vcf_limits,
                                        )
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
                                        if !is_valid_vcf_fileformat_line(trimmed) {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                self.vcf_limits,
                                            )
                                            .err()
                                            .expect("invalid fileformat must fail VcfReader");
                                            return Err(Error::VcfIo(err));
                                        }
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > self.vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > self.vcf_limits.max_header_bytes)
                                        {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                self.vcf_limits,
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
                                        let err = VcfReader::with_limits(
                                            &header_buf[..],
                                            self.vcf_limits,
                                        )
                                        .err()
                                        .expect("empty line in header must fail VcfReader");
                                        return Err(Error::VcfIo(err));
                                    }
                                    if trimmed.starts_with(b"##") {
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > self.vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > self.vcf_limits.max_header_bytes)
                                        {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                self.vcf_limits,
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
                                        let reader = VcfReader::with_limits(feed, self.vcf_limits)?;
                                        let column_count = reader.header().column_count;
                                        let mut chroms = ChromMapper::new(self.config.chrom_policy);
                                        let mut info_types = HashMap::new();
                                        emit_sanitized_vcf_header(
                                            reader.header(),
                                            &self.config,
                                            &mut chroms,
                                            &mut info_types,
                                            out,
                                        )?;
                                        return Ok((
                                            orig_len - slice.len(),
                                            Some(Box::new(VcfRedactBody {
                                                inbox,
                                                reader,
                                                record: VcfRecord::default(),
                                                pending_line: Vec::new(),
                                                column_count,
                                                chroms,
                                                info_types,
                                                rng: SplitMix64::new(self.config.seed),
                                                scratch: VcfRedactScratch::with_columns(
                                                    column_count,
                                                ),
                                            })),
                                        ));
                                    }

                                    let err =
                                        VcfReader::with_limits(&header_buf[..], self.vcf_limits)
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
                            header_buf,
                            pending_line,
                            seen_fileformat,
                            header_lines,
                            header_bytes,
                            out,
                        )?;
                        if let Some(body) = transition {
                            phase = VcfRedactPhase::Body(body);
                            let leftover = &pref[consumed..];
                            if !leftover.is_empty() {
                                let mut leftover_slice = leftover;
                                phase = self.push_phase(phase, &mut leftover_slice, out)?;
                            }
                            continue;
                        }
                    }

                    if !chunk.is_empty() {
                        let (consumed, transition) = process_slice(
                            chunk,
                            header_buf,
                            pending_line,
                            seen_fileformat,
                            header_lines,
                            header_bytes,
                            out,
                        )?;
                        *chunk = &chunk[consumed..];
                        if let Some(body) = transition {
                            phase = VcfRedactPhase::Body(body);
                        }
                    }
                }

                VcfRedactPhase::Body(body) => {
                    let bytes = *chunk;
                    *chunk = &[];

                    let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
                        {
                            let mut buf = body.inbox.lock().expect("redact line feed poisoned");
                            buf.extend_from_slice(&body.pending_line);
                            buf.extend_from_slice(&bytes[..=last_nl]);
                        }
                        body.pending_line.clear();
                        Self::drain_body_lines(body, &self.config, &mut self.count, out)?;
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
                                let mut buf = body.inbox.lock().expect("redact line feed poisoned");
                                buf.extend_from_slice(&body.pending_line);
                                buf.extend_from_slice(&tail[..take]);
                            }
                            body.pending_line.clear();
                            Self::drain_body_lines(body, &self.config, &mut self.count, out)?;
                        } else {
                            body.pending_line.extend_from_slice(tail);
                        }
                    }
                }

                VcfRedactPhase::Done => {
                    return Err(Error::VcfIo(
                        VcfReader::with_limits(&b""[..], self.vcf_limits)
                            .err()
                            .expect("empty buffer fails VcfReader"),
                    ));
                }
            }
        }

        Ok(phase)
    }

    fn finish(mut self, out: &mut Vec<u8>) -> Result<RedactReport, Error> {
        let phase = std::mem::replace(&mut self.phase, VcfRedactPhase::Done);
        match phase {
            VcfRedactPhase::Header {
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
                let reader = VcfReader::with_limits(raw, self.vcf_limits)?;
                let mut chroms = ChromMapper::new(self.config.chrom_policy);
                let mut info_types = HashMap::new();
                emit_sanitized_vcf_header(
                    reader.header(),
                    &self.config,
                    &mut chroms,
                    &mut info_types,
                    out,
                )?;
                Ok(RedactReport {
                    records_processed: self.count,
                })
            }
            VcfRedactPhase::Body(mut body) => {
                if !body.pending_line.is_empty() {
                    {
                        let mut buf = body.inbox.lock().expect("redact line feed poisoned");
                        buf.extend_from_slice(&body.pending_line);
                    }
                    Self::drain_body_lines(&mut body, &self.config, &mut self.count, out)?;
                }
                Ok(RedactReport {
                    records_processed: self.count,
                })
            }
            VcfRedactPhase::Done => Ok(RedactReport {
                records_processed: self.count,
            }),
        }
    }
}

enum RedactStreamInner {
    Seq(Box<SeqRedactStream>),
    Bed(Box<BedRedactStream>),
    Vcf(Box<VcfRedactStream>),
}

/// Push-based incremental `moonwater.redact` session (`moonwater-stream-v1`).
///
/// Streams plain-text FASTA, FASTQ, BED3+, or VCF 4.x records incrementally on
/// each [`Self::push`] call in `O(L_max + C)` RAM (where `C` is the number of
/// distinct contigs under `chromPolicy = "pseudonymize"`), producing bytes
/// bit-for-bit identical to [`redact`] across arbitrary chunk splits.
pub struct RedactStream {
    inner: RedactStreamInner,
}

impl RedactStream {
    /// Construct a new push-streaming redaction session for `config.format`.
    pub fn new(config: Config, limits: &Limits) -> Self {
        let inner = match config.format {
            Format::Fasta => RedactStreamInner::Seq(Box::new(SeqRedactStream::new(
                config,
                limits,
                PushFormat::Fasta,
            ))),
            Format::Fastq => RedactStreamInner::Seq(Box::new(SeqRedactStream::new(
                config,
                limits,
                PushFormat::Fastq,
            ))),
            Format::Bed => RedactStreamInner::Bed(Box::new(BedRedactStream::new(config, limits))),
            Format::Vcf => RedactStreamInner::Vcf(Box::new(VcfRedactStream::new(config, limits))),
        };
        Self { inner }
    }

    /// Push the next chunk of plain-text input bytes, appending newly redacted
    /// output bytes directly to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        match &mut self.inner {
            RedactStreamInner::Seq(stream) => stream.push(chunk, out),
            RedactStreamInner::Bed(stream) => stream.push(chunk, out),
            RedactStreamInner::Vcf(stream) => stream.push(chunk, out),
        }
    }

    /// Signal EOF, flush any trailing pending record into `out`, and return [`RedactReport`].
    pub fn finish(self, out: &mut Vec<u8>) -> Result<RedactReport, Error> {
        match self.inner {
            RedactStreamInner::Seq(stream) => stream.finish(out),
            RedactStreamInner::Bed(stream) => stream.finish(out),
            RedactStreamInner::Vcf(stream) => stream.finish(out),
        }
    }
}

/// Parse scientific configuration JSON for `moonwater.redact` v1.0.0.
///
/// Requires explicit `format` and `seed`. Optional fields (`qualities`,
/// `preserveMateSuffix`, `chromPolicy`, `coordinateShift`, `infoPolicy`) default
/// to their documented values when omitted and are strictly validated when
/// present. Rejects unknown keys, duplicate keys, wrong types, invalid UTF-8,
/// and trailing bytes with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing required fields `format` and `seed`".to_string(),
        ));
    }

    let mut format: Option<Format> = None;
    let mut seed: Option<u64> = None;
    let mut qualities: Option<QualitiesPolicy> = None;
    let mut preserve_mate_suffix: Option<bool> = None;
    let mut chrom_policy: Option<ChromPolicy> = None;
    let mut coordinate_shift: Option<CoordinateShift> = None;
    let mut info_policy: Option<InfoPolicy> = None;

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "format" => {
                if format.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `format`".to_string()));
                }
                let val = p.parse_string()?;
                format = Some(Format::parse(&val)?);
            }
            "seed" => {
                if seed.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `seed`".to_string()));
                }
                seed = Some(p.parse_u64("seed")?);
            }
            "qualities" => {
                if qualities.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `qualities`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                qualities = Some(QualitiesPolicy::parse(&val)?);
            }
            "preserveMateSuffix" => {
                if preserve_mate_suffix.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `preserveMateSuffix`".to_string(),
                    ));
                }
                preserve_mate_suffix = Some(p.parse_bool()?);
            }
            "chromPolicy" => {
                if chrom_policy.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `chromPolicy`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                chrom_policy = Some(ChromPolicy::parse(&val)?);
            }
            "coordinateShift" => {
                if coordinate_shift.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `coordinateShift`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                coordinate_shift = Some(CoordinateShift::parse(&val)?);
            }
            "infoPolicy" => {
                if info_policy.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `infoPolicy`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                info_policy = Some(InfoPolicy::parse(&val)?);
            }
            other => {
                return Err(Error::InvalidConfig(format!("unknown field `{other}`")));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(',') => {
                p.i += 1;
            }
            Some('}') => {
                p.i += 1;
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected `,` or `}` in config object".to_string(),
                ));
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config JSON".to_string(),
        ));
    }

    let format = format.ok_or_else(|| {
        Error::InvalidConfig(
            "missing required field `format` (`fasta`, `fastq`, `bed`, or `vcf`)".to_string(),
        )
    })?;
    let seed = seed.ok_or_else(|| {
        Error::InvalidConfig("missing required field `seed` (non-negative integer)".to_string())
    })?;

    Ok(Config {
        format,
        seed,
        qualities: qualities.unwrap_or(QualitiesPolicy::Keep),
        preserve_mate_suffix: preserve_mate_suffix.unwrap_or(true),
        chrom_policy: chrom_policy.unwrap_or(ChromPolicy::Keep),
        coordinate_shift: coordinate_shift.unwrap_or(CoordinateShift::RandomOffset),
        info_policy: info_policy.unwrap_or(InfoPolicy::Clear),
    })
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if matches!(c, ' ' | '\t' | '\n' | '\r') {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.peek() {
            Some(c) if c == expected => {
                self.i += c.len_utf8();
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{expected}` at byte {}",
                self.i
            ))),
        }
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        if self.s[self.i..].starts_with("true") {
            self.i += 4;
            Ok(true)
        } else if self.s[self.i..].starts_with("false") {
            self.i += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "expected boolean at byte {}",
                self.i
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.i;
        let bytes = self.s.as_bytes();
        if start >= bytes.len() || !bytes[start].is_ascii_digit() {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be a non-negative integer"
            )));
        }
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end < bytes.len() && matches!(bytes[end], b'.' | b'e' | b'E') {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be an integer, not a floating-point number"
            )));
        }
        let raw = &self.s[start..end];
        if raw.len() > 1 && raw.starts_with('0') {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must not have leading zeros"
            )));
        }
        let val = raw.parse::<u64>().map_err(|_| {
            Error::InvalidConfig(format!("field `{field}` exceeds unsigned 64-bit range"))
        })?;
        self.i = end;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect('"')?;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.i += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(esc) = self.peek() else {
                        return Err(Error::InvalidConfig(
                            "unterminated string escape".to_string(),
                        ));
                    };
                    self.i += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hex = self.s.get(self.i..self.i + 4).ok_or_else(|| {
                                Error::InvalidConfig("incomplete \\u escape in string".to_string())
                            })?;
                            let code = u32::from_str_radix(hex, 16).map_err(|_| {
                                Error::InvalidConfig("invalid \\u escape in string".to_string())
                            })?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                Error::InvalidConfig("invalid unicode scalar in string".to_string())
                            })?;
                            self.i += 4;
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported string escape sequence".to_string(),
                            ));
                        }
                    }
                }
                ch if (ch as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                ch => out.push(ch),
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitmix64_known_vectors() {
        let mut rng = SplitMix64::new(0);
        assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);

        let mut rng42 = SplitMix64::new(42);
        let first = rng42.next_u64();
        assert_eq!(first, SplitMix64::new(42).next_u64());
        assert_ne!(first, SplitMix64::new(43).next_u64());
    }

    #[test]
    fn contig_offset_in_declared_range_and_deterministic() {
        for seed in [0u64, 1, 42, 999_999, u64::MAX] {
            for chrom in ["chr1", "chr17", "1", "MT", "HLA-A*01:01"] {
                let d = contig_offset(seed, chrom);
                assert!((1_000..=1_000_000).contains(&d));
                assert_eq!(d, contig_offset(seed, chrom));
            }
        }
        assert_ne!(contig_offset(42, "chr1"), contig_offset(42, "chr2"));
        assert_ne!(contig_offset(42, "chr1"), contig_offset(43, "chr1"));
    }

    #[test]
    fn parse_config_requires_format_and_seed_and_validates_defaults() {
        let minimal = parse_config(br#"{"format":"fastq","seed":42}"#).unwrap();
        assert_eq!(minimal, Config::new(Format::Fastq, 42));

        let full = parse_config(
            br#"{"chromPolicy":"pseudonymize","coordinateShift":"none","format":"vcf","infoPolicy":"preserve_shape","preserveMateSuffix":false,"qualities":"scramble","seed":0}"#,
        )
        .unwrap();
        assert_eq!(full.format, Format::Vcf);
        assert_eq!(full.seed, 0);
        assert_eq!(full.qualities, QualitiesPolicy::Scramble);
        assert!(!full.preserve_mate_suffix);
        assert_eq!(full.chrom_policy, ChromPolicy::Pseudonymize);
        assert_eq!(full.coordinate_shift, CoordinateShift::None);
        assert_eq!(full.info_policy, InfoPolicy::PreserveShape);

        for bad in [
            &b"{}"[..],
            br#"{"format":"fasta"}"#,
            br#"{"seed":42}"#,
            br#"{"format":"bam","seed":42}"#,
            br#"{"format":"fasta","seed":-1}"#,
            br#"{"format":"fasta","seed":1.5}"#,
            br#"{"format":"fasta","seed":01}"#,
            br#"{"format":"fasta","seed":42,"extra":true}"#,
            br#"{"format":"fasta","seed":42,"seed":42}"#,
            br#"{"format":"fasta","seed":42} trailing"#,
        ] {
            assert!(
                parse_config(bad).is_err(),
                "expected config rejection for {}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    fn run_stream_chunked(
        input: &[u8],
        config: Config,
        limits: &Limits,
        chunk_size: usize,
    ) -> Result<(Vec<u8>, RedactReport), Error> {
        let mut stream = RedactStream::new(config, limits);
        let mut out = Vec::new();
        for chunk in input.chunks(chunk_size) {
            stream.push(chunk, &mut out)?;
        }
        let report = stream.finish(&mut out)?;
        Ok((out, report))
    }

    #[test]
    fn redact_stream_matches_whole_buffer_across_all_formats_and_chunk_sizes() {
        let limits = Limits::default();
        let cases: &[(&str, Config, &[u8])] = &[
            (
                "fasta_basic",
                Config::new(Format::Fasta, 42),
                b">PATIENT_01/1 secret\nACGTacgtNnRY\nUugg\n>PATIENT_02 2:N:0:ATCG\nTTTT\n",
            ),
            (
                "fastq_scramble_quals",
                Config {
                    qualities: QualitiesPolicy::Scramble,
                    preserve_mate_suffix: true,
                    ..Config::new(Format::Fastq, 1337)
                },
                b"@MRN12345/1 lane=1\r\nACGTN\r\n+\r\nIIIII\r\n@MRN12345/2 lane=1\nTGCA\n+\nHHHH",
            ),
            (
                "bed_pseudonymize_and_shift",
                Config {
                    chrom_policy: ChromPolicy::Pseudonymize,
                    coordinate_shift: CoordinateShift::RandomOffset,
                    ..Config::new(Format::Bed, 7)
                },
                b"track name=\"clinic\"\nchr1\t100\t250\tBRCA1\t500\t+\r\nchrX\t0\t50\nchr1\t300\t400",
            ),
            (
                "vcf_preserve_shape_pseudonymize_samples",
                Config {
                    chrom_policy: ChromPolicy::Pseudonymize,
                    coordinate_shift: CoordinateShift::RandomOffset,
                    info_policy: InfoPolicy::PreserveShape,
                    ..Config::new(Format::Vcf, 99)
                },
                concat!(
                    "##fileformat=VCFv4.2\r\n",
                    "##patient=DO_NOT_LEAK\r\n",
                    "##contig=<ID=chr1,length=248956422>\r\n",
                    "##FILTER=<ID=LowQual,Description=\"Secret\">\r\n",
                    "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\r\n",
                    "##INFO=<ID=AF,Number=A,Type=Float,Description=\"AF\">\r\n",
                    "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"GT\">\r\n",
                    "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tJOHN_DOE\tJANE_DOE\r\n",
                    "chr1\t1000\trs123\tA\tG,T\t99.5\tPASS\tDP=42;AF=0.25,0.5\tGT:DP\t0/1:20\t1|2:22\r\n",
                    "chr1\t2000\t.\tC\tC[chr2:5000[\t.\tLowQual\t.\tGT\t./.\t0/0"
                )
                .as_bytes(),
            ),
            (
                "vcf_header_only_no_trailing_newline",
                Config::new(Format::Vcf, 5),
                b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
            ),
        ];

        for &(label, config, input) in cases {
            let mut expected = Vec::new();
            let expected_report = redact(input, &mut expected, &config, &limits)
                .unwrap_or_else(|e| panic!("{label}: whole-buffer redact failed: {e}"));

            for chunk_size in [1usize, 2, 7, 13, 64, 4096] {
                let (actual, actual_report) =
                    run_stream_chunked(input, config, &limits, chunk_size)
                        .unwrap_or_else(|e| panic!("{label} chunk={chunk_size}: failed: {e}"));
                assert_eq!(
                    actual, expected,
                    "{label} output diverged at chunk_size={chunk_size}"
                );
                assert_eq!(
                    actual_report, expected_report,
                    "{label} report diverged at chunk_size={chunk_size}"
                );
            }
        }
    }

    #[test]
    fn redact_stream_rejects_compressed_empty_and_overflow_cleanly() {
        let limits = Limits::default();
        for format in [Format::Fasta, Format::Fastq, Format::Bed, Format::Vcf] {
            let gz = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
            for chunk_size in [1usize, 3, 8] {
                let err = run_stream_chunked(gz, Config::new(format, 42), &limits, chunk_size)
                    .unwrap_err();
                assert!(
                    !err.is_limit(),
                    "compressed input should be input error for {format:?}"
                );
            }
        }

        // Empty VCF fails closed; empty BED/FASTA/FASTQ succeed with 0 records.
        assert!(run_stream_chunked(b"", Config::new(Format::Vcf, 42), &limits, 1).is_err());
        let (out, rep) = run_stream_chunked(b"", Config::new(Format::Bed, 42), &limits, 1).unwrap();
        assert!(out.is_empty());
        assert_eq!(rep.records_processed, 0);

        // Coordinate overflow on BED fails closed with limit error.
        let overflow_bed = format!("chr1\t{}\t{}\n", u64::MAX - 5, u64::MAX);
        let err = run_stream_chunked(
            overflow_bed.as_bytes(),
            Config::new(Format::Bed, 42),
            &limits,
            7,
        )
        .unwrap_err();
        assert!(err.is_limit());
    }
}
