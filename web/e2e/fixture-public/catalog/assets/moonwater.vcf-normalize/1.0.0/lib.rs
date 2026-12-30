//! Moonwater Microtool: `moonwater.vcf-normalize`
//! Version: `1.0.0`
//! Contract: `specs/tools/vcf-normalize-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio`, `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `full-reference-or-sort`; inputs `reference` (materialize-index), `variants` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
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
//! use moonwater_vcf_normalize::{
//!     normalize_vcf, ChromMismatchPolicy, Config, Limits, RefMismatchPolicy,
//! };
//!
//! let reference: &[u8] = b">chr1 synthetic\nAAAAACGTACGTAAAACCCC\n";
//! let variants: &[u8] = b"##fileformat=VCFv4.2\n\
//!                         #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
//!                         chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\t.\n";
//! let mut out = Vec::new();
//! let config = Config::new(RefMismatchPolicy::Reject, ChromMismatchPolicy::Reject);
//! let report = normalize_vcf(variants, reference, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_read, 1);
//! assert_eq!(report.records_emitted, 1);
//! assert_eq!(report.records_normalized, 1);
//! assert_eq!(
//!     out,
//!     b"##fileformat=VCFv4.2\n\
//!       #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
//!       chr1\t12\tdel1\tTAA\tT\t80\tPASS\t.\n"
//! );
//! # Ok::<(), moonwater_vcf_normalize::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{self, BufRead, Read, Seek, Write};
use std::sync::{Arc, Mutex};

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FaiError, FaiIndex, FastaReader, FastaRecord,
    Format as SeqFormat, PushSeqDecoder, PushSeqError, ReaderLimits as SeqReaderLimits,
    Record as SeqRecord,
};
use moonwater_vcfio::{Error as VcfIoError, Limits as VcfIoLimits, VcfReader, VcfRecord};

/// Policy when a VCF record's `REF` allele does not match the FASTA reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RefMismatchPolicy {
    /// Fail closed with [`Error::RefMismatch`] (exit code 2; matches `bcftools norm -c e`).
    #[default]
    Reject,
    /// Drop mismatched records cleanly and continue (matches `bcftools norm -c x`).
    Skip,
}

impl RefMismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            RefMismatchPolicy::Reject => "reject",
            RefMismatchPolicy::Skip => "skip",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "reject" => Ok(RefMismatchPolicy::Reject),
            "skip" => Ok(RefMismatchPolicy::Skip),
            other => Err(Error::InvalidConfig(format!(
                "invalid refMismatchPolicy `{other}` (expected `reject` or `skip`)"
            ))),
        }
    }
}

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// `variants` and `reference` (e.g. `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Reject with [`Error::ChromNamingMismatch`] and 0 output bytes when an
    /// unmatched contig appears before any exact match and matches `reference`
    /// after canonical contig normalization.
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

/// Scientific configuration for `moonwater.vcf-normalize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    pub ref_mismatch_policy: RefMismatchPolicy,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
}

impl Config {
    pub const fn new(
        ref_mismatch_policy: RefMismatchPolicy,
        chrom_mismatch_policy: ChromMismatchPolicy,
    ) -> Self {
        Self {
            ref_mismatch_policy,
            chrom_mismatch_policy,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory and record
/// counts without altering scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single VCF input line.
    pub max_line_bytes: usize,
    /// Maximum bytes allowed for a single FASTA contig record (header + sequence).
    pub max_record_bytes: usize,
    /// Maximum cumulative sequence bytes loaded across all reference FASTA contigs.
    pub max_reference_bytes: usize,
    /// Maximum records permitted independently per input stream (`reference` or `variants`).
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = VcfIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORD_BYTES: usize = SeqReaderLimits::DEFAULT_MAX_RECORD_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = VcfIoLimits::DEFAULT_MAX_RECORDS;

    #[cfg(target_pointer_width = "64")]
    pub const DEFAULT_MAX_REFERENCE_BYTES: usize = 4 * 1024 * 1024 * 1024;
    #[cfg(not(target_pointer_width = "64"))]
    pub const DEFAULT_MAX_REFERENCE_BYTES: usize = 1024 * 1024 * 1024;

    pub const fn new(
        max_line_bytes: usize,
        max_record_bytes: usize,
        max_reference_bytes: usize,
        max_records: usize,
    ) -> Self {
        Self {
            max_line_bytes,
            max_record_bytes,
            max_reference_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_MAX_LINE_BYTES,
            Self::DEFAULT_MAX_RECORD_BYTES,
            Self::DEFAULT_MAX_REFERENCE_BYTES,
            Self::DEFAULT_MAX_RECORDS,
        )
    }
}

/// Exact accounting summary returned alongside the normalized VCF 4.x byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NormalizeReport {
    pub reference_contigs: u64,
    pub records_read: u64,
    pub records_emitted: u64,
    pub records_normalized: u64,
    pub records_skipped: u64,
}

/// Structured error returned by `moonwater.vcf-normalize`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA input, compressed input, limit exceeded in `seqio`, or reader I/O error on `reference`.
    SeqIo(SeqIoError),
    /// Malformed VCF 4.x input, compressed input, limit exceeded in `vcfio`, or reader I/O error on `variants`.
    VcfIo(VcfIoError),
    /// Reference FASTA contains 0 contig records.
    EmptyReference,
    /// Reference FASTA contig name is empty or contains non-printable ASCII bytes.
    InvalidRefChrom { record: u64 },
    /// Reference FASTA defines the same contig name more than once.
    DuplicateChrom { chrom: String, record: u64 },
    /// Reference FASTA contig count exceeded `Limits::max_records`.
    TooManyReferenceContigs { limit: usize },
    /// Cumulative FASTA reference sequence bytes exceeded `Limits::max_reference_bytes`.
    ReferenceTooLarge { limit: usize },
    /// VCF and reference share 0 exact chromosomes while at least one pair
    /// matches after canonical contig normalization under [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        vcf_chrom: String,
        reference_chrom: String,
    },
    /// A VCF record references a chromosome absent from `reference`.
    UnknownChrom {
        chrom: String,
        line: u64,
        record: u64,
    },
    /// VCF `REF` span `(POS - 1) + REF.len()` exceeds the contig length in `reference`.
    CoordinateOutOfBounds {
        chrom: String,
        pos: u64,
        ref_len: u64,
        chrom_size: u64,
        line: u64,
        record: u64,
    },
    /// VCF `REF` allele does not match the FASTA reference under [`RefMismatchPolicy::Reject`].
    RefMismatch {
        chrom: String,
        pos: u64,
        ref_len: u64,
        first_mismatch_offset: u64,
        line: u64,
        record: u64,
    },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// VCF coordinate arithmetic `(POS - 1) + REF.len()` overflowed `u64`.
    Overflow,
    /// Malformed `.fai` index or mismatched FASTA slice during indexed reference access.
    Fai(FaiError),
    /// Underlying output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow
            | Error::TooManyReferenceContigs { .. }
            | Error::ReferenceTooLarge { .. } => true,
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            Error::VcfIo(err) => err.is_limit(),
            Error::Fai(err) => err.is_limit(),
            Error::EmptyReference
            | Error::InvalidRefChrom { .. }
            | Error::DuplicateChrom { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::CoordinateOutOfBounds { .. }
            | Error::RefMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "port `reference`: {err}"),
            Error::VcfIo(err) => write!(f, "port `variants`: {err}"),
            Error::EmptyReference => {
                write!(f, "port `reference`: FASTA reference contains no contigs")
            }
            Error::InvalidRefChrom { record } => write!(
                f,
                "port `reference`: FASTA contig name must be non-empty printable ASCII (record {record})"
            ),
            Error::DuplicateChrom { chrom, record } => write!(
                f,
                "port `reference`: duplicate contig `{chrom}` in FASTA reference (record {record})"
            ),
            Error::TooManyReferenceContigs { limit } => write!(
                f,
                "port `reference`: reference exceeds the {limit}-record limit"
            ),
            Error::ReferenceTooLarge { limit } => write!(
                f,
                "port `reference`: cumulative reference sequence exceeds the {limit}-byte limit"
            ),
            Error::ChromNamingMismatch {
                vcf_chrom,
                reference_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: VCF and reference share 0 exact chromosomes, \
                 but VCF `{vcf_chrom}` and reference `{reference_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::UnknownChrom {
                chrom,
                line,
                record,
            } => write!(
                f,
                "port `variants`: chromosome `{chrom}` not found in reference FASTA (line {line}) (record {record})"
            ),
            Error::CoordinateOutOfBounds {
                chrom,
                pos,
                ref_len,
                chrom_size,
                line,
                record,
            } => write!(
                f,
                "port `variants`: VCF REF span at `{chrom}:{pos}` (len {ref_len}) exceeds reference contig length {chrom_size} (line {line}) (record {record})"
            ),
            // PHI-safe diagnostic (ADR-0010): never echo raw long allele sequences.
            Error::RefMismatch {
                chrom,
                pos,
                ref_len,
                first_mismatch_offset,
                line,
                record,
            } => write!(
                f,
                "port `variants`: REF allele does not match reference FASTA at `{chrom}:{pos}` (REF length {ref_len}, first mismatch at 0-based offset {first_mismatch_offset}) (line {line}) (record {record})"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "VCF REF span (POS - 1 + REF.len()) overflowed u64"),
            Error::Fai(err) => write!(f, "port `reference`: {err}"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::VcfIo(err) => Some(err),
            Error::Fai(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::EmptyReference
            | Error::InvalidRefChrom { .. }
            | Error::DuplicateChrom { .. }
            | Error::TooManyReferenceContigs { .. }
            | Error::ReferenceTooLarge { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::CoordinateOutOfBounds { .. }
            | Error::RefMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Overflow => None,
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

/// Returns `true` iff `allele` is a non-empty nucleotide string over ASCII `A/C/G/T/N`
/// (case-insensitive).
#[inline]
fn is_nucleotide_allele(allele: &str) -> bool {
    !allele.is_empty()
        && allele.bytes().all(|b| {
            matches!(
                b,
                b'A' | b'C' | b'G' | b'T' | b'N' | b'a' | b'c' | b'g' | b't' | b'n'
            )
        })
}

fn write_vcf_header<W: Write>(writer: &mut W, header_lines: &[Vec<u8>]) -> Result<(), Error> {
    for line in header_lines {
        writer.write_all(line).map_err(Error::Io)?;
        writer.write_all(b"\n").map_err(Error::Io)?;
    }
    Ok(())
}

fn write_deque<W: Write>(writer: &mut W, deque: &VecDeque<u8>) -> Result<(), Error> {
    let (front, back) = deque.as_slices();
    if !front.is_empty() {
        writer.write_all(front).map_err(Error::Io)?;
    }
    if !back.is_empty() {
        writer.write_all(back).map_err(Error::Io)?;
    }
    Ok(())
}

fn deque_eq_bytes(deque: &VecDeque<u8>, bytes: &[u8]) -> bool {
    if deque.len() != bytes.len() {
        return false;
    }
    let (front, back) = deque.as_slices();
    front == &bytes[..front.len()] && back == &bytes[front.len()..]
}

fn alleles_equal_raw(alleles: &[VecDeque<u8>], raw_ref: &str, raw_alt: &str) -> bool {
    if !deque_eq_bytes(&alleles[0], raw_ref.as_bytes()) {
        return false;
    }
    let mut alt_iter = raw_alt.split(',');
    for alt_deque in &alleles[1..] {
        match alt_iter.next() {
            Some(seg) if deque_eq_bytes(alt_deque, seg.as_bytes()) => {}
            _ => return false,
        }
    }
    alt_iter.next().is_none()
}

/// Write a normalized VCF data record replacing only `POS`, `REF`, and `ALT`,
/// while preserving `CHROM`, `ID`, `QUAL`, `FILTER`, `INFO`, `FORMAT`, and all
/// sample columns verbatim from `raw_line`.
fn write_normalized_record<W: Write>(
    writer: &mut W,
    raw_line: &[u8],
    pos: u64,
    alleles: &[VecDeque<u8>],
) -> Result<(), Error> {
    let mut tabs = [0usize; 5];
    let mut found = 0usize;
    for (idx, &b) in raw_line.iter().enumerate() {
        if b == b'\t' {
            tabs[found] = idx;
            found += 1;
            if found == 5 {
                break;
            }
        }
    }
    debug_assert_eq!(found, 5, "validated VCF line must have >= 8 tab columns");
    let chrom_bytes = &raw_line[..tabs[0]];
    let id_bytes = &raw_line[tabs[1] + 1..tabs[2]];
    let tail_bytes = &raw_line[tabs[4]..];

    writer.write_all(chrom_bytes).map_err(Error::Io)?;
    writer.write_all(b"\t").map_err(Error::Io)?;
    write!(writer, "{pos}").map_err(Error::Io)?;
    writer.write_all(b"\t").map_err(Error::Io)?;
    writer.write_all(id_bytes).map_err(Error::Io)?;
    writer.write_all(b"\t").map_err(Error::Io)?;
    write_deque(writer, &alleles[0])?;
    writer.write_all(b"\t").map_err(Error::Io)?;
    for (i, alt) in alleles[1..].iter().enumerate() {
        if i > 0 {
            writer.write_all(b",").map_err(Error::Io)?;
        }
        write_deque(writer, alt)?;
    }
    writer.write_all(tail_bytes).map_err(Error::Io)?;
    writer.write_all(b"\n").map_err(Error::Io)?;
    Ok(())
}

/// Exact Tan, Abecasis & Kang (2015) Algorithm 1 joint parsimony and left-alignment
/// for pure-nucleotide alleles (`alleles[0]` = uppercase `REF`, `alleles[1..]` =
/// uppercase `ALT`s) against uppercase `chrom_seq`.
fn normalize_alleles_in_place(pos: &mut u64, alleles: &mut [VecDeque<u8>], chrom_seq: &[u8]) {
    debug_assert!(alleles.len() >= 2);
    // Guard against degenerate monomorphic all-identical alleles (e.g. AAA -> AAA):
    // no difference exists to anchor left-alignment, so leave unchanged rather
    // than sliding to contig start POS = 1.
    if alleles[1..].iter().all(|a| a == &alleles[0]) {
        return;
    }

    // 1. Right-trim & left-align loop.
    while let Some(&last_base) = alleles[0].back() {
        if !alleles[1..].iter().all(|a| a.back() == Some(&last_base)) {
            break;
        }
        for allele in alleles.iter_mut() {
            allele.pop_back();
        }
        if alleles.iter().any(VecDeque::is_empty) {
            if *pos == 1 {
                // Cannot extend left past contig position 1; restore popped byte and stop.
                for allele in alleles.iter_mut() {
                    allele.push_back(last_base);
                }
                break;
            }
            *pos -= 1;
            let left_base = chrom_seq[(*pos - 1) as usize];
            for allele in alleles.iter_mut() {
                allele.push_front(left_base);
            }
        }
    }

    // 2. Left-trim loop (parsimony).
    while let Some(&first_base) = alleles[0].front() {
        if !alleles
            .iter()
            .all(|a| a.len() >= 2 && a.front() == Some(&first_base))
        {
            break;
        }
        for allele in alleles.iter_mut() {
            allele.pop_front();
        }
        *pos += 1;
    }
}

struct ReferenceBuilder {
    reference: HashMap<String, Vec<u8>>,
    total_ref_bytes: usize,
    ref_records_seen: u64,
    limits: Limits,
}

impl ReferenceBuilder {
    fn new(limits: Limits) -> Self {
        Self {
            reference: HashMap::new(),
            total_ref_bytes: 0,
            ref_records_seen: 0,
            limits,
        }
    }

    fn push_contig(&mut self, header: &[u8], mut seq: Vec<u8>) -> Result<(), Error> {
        let rec_idx = self.ref_records_seen;
        if rec_idx >= self.limits.max_records as u64 {
            return Err(Error::TooManyReferenceContigs {
                limit: self.limits.max_records,
            });
        }

        // First ASCII-whitespace-delimited token of the FASTA header.
        let id_bytes = header.split(u8::is_ascii_whitespace).next().unwrap_or(&[]);
        if id_bytes.is_empty() || !id_bytes.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
            return Err(Error::InvalidRefChrom { record: rec_idx });
        }
        let chrom = std::str::from_utf8(id_bytes)
            .expect("validated printable ASCII contig name is valid UTF-8")
            .to_string();

        self.total_ref_bytes = match self.total_ref_bytes.checked_add(seq.len()) {
            Some(total) if total <= self.limits.max_reference_bytes => total,
            _ => {
                return Err(Error::ReferenceTooLarge {
                    limit: self.limits.max_reference_bytes,
                });
            }
        };

        if self.reference.contains_key(&chrom) {
            return Err(Error::DuplicateChrom {
                chrom,
                record: rec_idx,
            });
        }

        seq.make_ascii_uppercase();
        self.reference.insert(chrom, seq);
        self.ref_records_seen += 1;
        Ok(())
    }

    fn finish(self, config: Config) -> Result<NormalizeEngine, Error> {
        if self.reference.is_empty() {
            return Err(Error::EmptyReference);
        }
        let reference_contigs = self.reference.len() as u64;

        // Build deterministic canonical contig index for silent-mismatch guardrail.
        let ref_norm_to_min_chrom: Option<HashMap<String, String>> =
            if config.chrom_mismatch_policy == ChromMismatchPolicy::Reject {
                let mut map: HashMap<String, String> = HashMap::with_capacity(self.reference.len());
                for chrom in self.reference.keys() {
                    let norm = normalize_chrom(chrom);
                    match map.get_mut(&norm) {
                        Some(existing) => {
                            if chrom.as_bytes() < existing.as_bytes() {
                                existing.clear();
                                existing.push_str(chrom);
                            }
                        }
                        None => {
                            map.insert(norm, chrom.clone());
                        }
                    }
                }
                Some(map)
            } else {
                None
            };

        Ok(NormalizeEngine {
            config,
            reference: self.reference,
            reference_contigs,
            ref_norm_to_min_chrom,
            header_written: false,
            matched_exact: false,
            records_emitted: 0,
            records_normalized: 0,
            records_skipped: 0,
            alleles: Vec::new(),
        })
    }
}

struct NormalizeEngine {
    config: Config,
    reference: HashMap<String, Vec<u8>>,
    reference_contigs: u64,
    ref_norm_to_min_chrom: Option<HashMap<String, String>>,
    header_written: bool,
    matched_exact: bool,
    records_emitted: u64,
    records_normalized: u64,
    records_skipped: u64,
    alleles: Vec<VecDeque<u8>>,
}

impl NormalizeEngine {
    fn observe_record<W: Write>(
        &mut self,
        header_lines: &[Vec<u8>],
        vcf_rec: &VcfRecord,
        raw_line: &[u8],
        line: u64,
        rec_idx: u64,
        writer: &mut W,
    ) -> Result<(), Error> {
        let Some(chrom_seq) = self.reference.get(vcf_rec.chrom.as_str()) else {
            if !self.matched_exact {
                if let Some(ref norm_map) = self.ref_norm_to_min_chrom {
                    let norm = normalize_chrom(&vcf_rec.chrom);
                    if let Some(ref_chrom) = norm_map.get(&norm) {
                        return Err(Error::ChromNamingMismatch {
                            vcf_chrom: vcf_rec.chrom.clone(),
                            reference_chrom: ref_chrom.clone(),
                        });
                    }
                }
            }
            return Err(Error::UnknownChrom {
                chrom: vcf_rec.chrom.clone(),
                line,
                record: rec_idx,
            });
        };
        self.matched_exact = true;

        // Validate 1-based POS and REF span against reference contig length.
        let start0 = vcf_rec.pos - 1;
        let ref_len = vcf_rec.ref_allele.len() as u64;
        let end0 = start0.checked_add(ref_len).ok_or(Error::Overflow)?;
        let chrom_size = chrom_seq.len() as u64;
        if end0 > chrom_size {
            return Err(Error::CoordinateOutOfBounds {
                chrom: vcf_rec.chrom.clone(),
                pos: vcf_rec.pos,
                ref_len,
                chrom_size,
                line,
                record: rec_idx,
            });
        }

        // Verify uppercase REF matches FASTA reference slice.
        let ref_slice = &chrom_seq[start0 as usize..end0 as usize];
        let mismatch_offset = vcf_rec
            .ref_allele
            .bytes()
            .zip(ref_slice.iter())
            .position(|(v, &r)| v.to_ascii_uppercase() != r);
        if let Some(offset) = mismatch_offset {
            match self.config.ref_mismatch_policy {
                RefMismatchPolicy::Reject => {
                    return Err(Error::RefMismatch {
                        chrom: vcf_rec.chrom.clone(),
                        pos: vcf_rec.pos,
                        ref_len,
                        first_mismatch_offset: offset as u64,
                        line,
                        record: rec_idx,
                    });
                }
                RefMismatchPolicy::Skip => {
                    self.records_skipped += 1;
                    return Ok(());
                }
            }
        }

        if !self.header_written {
            write_vcf_header(writer, header_lines)?;
            self.header_written = true;
        }

        // Non-nucleotide pass-through: ALT == "." or any non-ACGTN allele in REF or ALT.
        let all_nucleotide = vcf_rec.alt_raw != "."
            && is_nucleotide_allele(&vcf_rec.ref_allele)
            && vcf_rec.alt_alleles().all(is_nucleotide_allele);

        if !all_nucleotide {
            writer.write_all(raw_line).map_err(Error::Io)?;
            writer.write_all(b"\n").map_err(Error::Io)?;
            self.records_emitted += 1;
            return Ok(());
        }

        // Prepare uppercase allele deques and apply exact Tan et al. Algorithm 1.
        self.alleles.clear();
        self.alleles.push(
            vcf_rec
                .ref_allele
                .bytes()
                .map(|b| b.to_ascii_uppercase())
                .collect(),
        );
        for alt in vcf_rec.alt_alleles() {
            self.alleles
                .push(alt.bytes().map(|b| b.to_ascii_uppercase()).collect());
        }

        // Degenerate all-identical alleles pass through verbatim.
        if self.alleles[1..].iter().all(|a| a == &self.alleles[0]) {
            writer.write_all(raw_line).map_err(Error::Io)?;
            writer.write_all(b"\n").map_err(Error::Io)?;
            self.records_emitted += 1;
            return Ok(());
        }

        let mut pos = vcf_rec.pos;
        normalize_alleles_in_place(&mut pos, &mut self.alleles, chrom_seq);

        if pos == vcf_rec.pos
            && alleles_equal_raw(&self.alleles, &vcf_rec.ref_allele, &vcf_rec.alt_raw)
        {
            writer.write_all(raw_line).map_err(Error::Io)?;
            writer.write_all(b"\n").map_err(Error::Io)?;
        } else {
            write_normalized_record(writer, raw_line, pos, &self.alleles)?;
            self.records_normalized += 1;
        }
        self.records_emitted += 1;
        Ok(())
    }

    fn normalize_record_in_place(
        &mut self,
        vcf_rec: &mut VcfRecord,
        line: u64,
        rec_idx: u64,
    ) -> Result<bool, Error> {
        let Some(chrom_seq) = self.reference.get(vcf_rec.chrom.as_str()) else {
            if !self.matched_exact {
                if let Some(ref norm_map) = self.ref_norm_to_min_chrom {
                    let norm = normalize_chrom(&vcf_rec.chrom);
                    if let Some(ref_chrom) = norm_map.get(&norm) {
                        return Err(Error::ChromNamingMismatch {
                            vcf_chrom: vcf_rec.chrom.clone(),
                            reference_chrom: ref_chrom.clone(),
                        });
                    }
                }
            }
            return Err(Error::UnknownChrom {
                chrom: vcf_rec.chrom.clone(),
                line,
                record: rec_idx,
            });
        };
        self.matched_exact = true;

        let start0 = vcf_rec.pos - 1;
        let ref_len = vcf_rec.ref_allele.len() as u64;
        let end0 = start0.checked_add(ref_len).ok_or(Error::Overflow)?;
        let chrom_size = chrom_seq.len() as u64;
        if end0 > chrom_size {
            return Err(Error::CoordinateOutOfBounds {
                chrom: vcf_rec.chrom.clone(),
                pos: vcf_rec.pos,
                ref_len,
                chrom_size,
                line,
                record: rec_idx,
            });
        }

        let ref_slice = &chrom_seq[start0 as usize..end0 as usize];
        let mismatch_offset = vcf_rec
            .ref_allele
            .bytes()
            .zip(ref_slice.iter())
            .position(|(v, &r)| v.to_ascii_uppercase() != r);
        if let Some(offset) = mismatch_offset {
            match self.config.ref_mismatch_policy {
                RefMismatchPolicy::Reject => {
                    return Err(Error::RefMismatch {
                        chrom: vcf_rec.chrom.clone(),
                        pos: vcf_rec.pos,
                        ref_len,
                        first_mismatch_offset: offset as u64,
                        line,
                        record: rec_idx,
                    });
                }
                RefMismatchPolicy::Skip => {
                    self.records_skipped += 1;
                    return Ok(false);
                }
            }
        }

        let all_nucleotide = vcf_rec.alt_raw != "."
            && is_nucleotide_allele(&vcf_rec.ref_allele)
            && vcf_rec.alt_alleles().all(is_nucleotide_allele);
        if !all_nucleotide {
            self.records_emitted += 1;
            return Ok(true);
        }

        self.alleles.clear();
        self.alleles.push(
            vcf_rec
                .ref_allele
                .bytes()
                .map(|b| b.to_ascii_uppercase())
                .collect(),
        );
        for alt in vcf_rec.alt_alleles() {
            self.alleles
                .push(alt.bytes().map(|b| b.to_ascii_uppercase()).collect());
        }

        if self.alleles[1..].iter().all(|a| a == &self.alleles[0]) {
            self.records_emitted += 1;
            return Ok(true);
        }

        let mut pos = vcf_rec.pos;
        normalize_alleles_in_place(&mut pos, &mut self.alleles, chrom_seq);

        if pos != vcf_rec.pos
            || !alleles_equal_raw(&self.alleles, &vcf_rec.ref_allele, &vcf_rec.alt_raw)
        {
            vcf_rec.pos = pos;
            vcf_rec.ref_allele.clear();
            for &b in &self.alleles[0] {
                vcf_rec.ref_allele.push(b as char);
            }
            vcf_rec.alt_raw.clear();
            for (i, allele) in self.alleles[1..].iter().enumerate() {
                if i > 0 {
                    vcf_rec.alt_raw.push(',');
                }
                for &b in allele {
                    vcf_rec.alt_raw.push(b as char);
                }
            }
            self.records_normalized += 1;
        }
        self.records_emitted += 1;
        Ok(true)
    }
}

/// Record-level `moonwater.vcf-normalize` stage for fused single-pass VCF pipelines
/// (Constitution Article 13 Phase E).
///
/// Shares 100% of FASTA reference indexing, reference validation, and Tan et al.
/// Algorithm 1 left-alignment with [`normalize_vcf`] while mutating [`VcfRecord`]
/// (`pos`, `ref_allele`, `alt_raw`) in place without intermediate VCF serialization.
pub struct VcfNormalizeRecordStage {
    engine: NormalizeEngine,
}

impl VcfNormalizeRecordStage {
    /// Parse and index `reference_reader` and construct a record-level VCF normalize stage.
    pub fn new<RF: BufRead>(
        reference_reader: RF,
        config: Config,
        limits: &Limits,
    ) -> Result<Self, Error> {
        let seq_limits = SeqReaderLimits::new(limits.max_record_bytes);
        let mut fasta_reader = FastaReader::with_limits(reference_reader, seq_limits);
        let mut fasta_rec = FastaRecord::default();
        let mut ref_builder = ReferenceBuilder::new(*limits);

        while fasta_reader
            .read_record(&mut fasta_rec)
            .map_err(Error::SeqIo)?
        {
            let seq = std::mem::take(&mut fasta_rec.seq);
            ref_builder.push_contig(&fasta_rec.header, seq)?;
        }

        let engine = ref_builder.finish(config)?;
        Ok(Self { engine })
    }

    /// Validate and left-align `vcf_rec` in place.
    ///
    /// Returns `Ok(true)` if the record should continue downstream, or `Ok(false)`
    /// if skipped under [`RefMismatchPolicy::Skip`].
    pub fn normalize_in_place(
        &mut self,
        vcf_rec: &mut VcfRecord,
        line: u64,
        rec_idx: u64,
    ) -> Result<bool, Error> {
        self.engine
            .normalize_record_in_place(vcf_rec, line, rec_idx)
    }

    /// Returns `true` when `refMismatchPolicy == "reject"`, guaranteeing that
    /// valid records are never dropped silently (preserves exact downstream record indices).
    pub const fn rejects_ref_mismatch(&self) -> bool {
        matches!(
            self.engine.config.ref_mismatch_policy,
            RefMismatchPolicy::Reject
        )
    }

    /// Thread-safe (`&self`) shared-reference normalization for chunk-parallel fused VCF workers.
    ///
    /// Uses caller-owned `alleles_scratch` and does not mutate reference state. When an
    /// unknown chromosome is encountered, returns [`Error::UnknownChrom`]; the caller
    /// must invoke [`Self::resolve_unknown_chrom`] on the earliest error if no prior record
    /// matched an exact reference contig.
    pub fn normalize_in_place_shared(
        &self,
        scratch: &mut VcfNormalizeWorkerScratch,
        vcf_rec: &mut VcfRecord,
        line: u64,
        rec_idx: u64,
    ) -> Result<bool, Error> {
        let Some(chrom_seq) = self.engine.reference.get(vcf_rec.chrom.as_str()) else {
            return Err(Error::UnknownChrom {
                chrom: vcf_rec.chrom.clone(),
                line,
                record: rec_idx,
            });
        };

        let start0 = vcf_rec.pos - 1;
        let ref_len = vcf_rec.ref_allele.len() as u64;
        let end0 = start0.checked_add(ref_len).ok_or(Error::Overflow)?;
        let chrom_size = chrom_seq.len() as u64;
        if end0 > chrom_size {
            return Err(Error::CoordinateOutOfBounds {
                chrom: vcf_rec.chrom.clone(),
                pos: vcf_rec.pos,
                ref_len,
                chrom_size,
                line,
                record: rec_idx,
            });
        }

        let ref_slice = &chrom_seq[start0 as usize..end0 as usize];
        let mismatch_offset = vcf_rec
            .ref_allele
            .bytes()
            .zip(ref_slice.iter())
            .position(|(v, &r)| v.to_ascii_uppercase() != r);
        if let Some(offset) = mismatch_offset {
            match self.engine.config.ref_mismatch_policy {
                RefMismatchPolicy::Reject => {
                    return Err(Error::RefMismatch {
                        chrom: vcf_rec.chrom.clone(),
                        pos: vcf_rec.pos,
                        ref_len,
                        first_mismatch_offset: offset as u64,
                        line,
                        record: rec_idx,
                    });
                }
                RefMismatchPolicy::Skip => return Ok(false),
            }
        }

        let all_nucleotide = vcf_rec.alt_raw != "."
            && is_nucleotide_allele(&vcf_rec.ref_allele)
            && vcf_rec.alt_alleles().all(is_nucleotide_allele);
        if !all_nucleotide {
            return Ok(true);
        }

        let alleles = &mut scratch.alleles;
        alleles.clear();
        alleles.push(
            vcf_rec
                .ref_allele
                .bytes()
                .map(|b| b.to_ascii_uppercase())
                .collect(),
        );
        for alt in vcf_rec.alt_alleles() {
            alleles.push(alt.bytes().map(|b| b.to_ascii_uppercase()).collect());
        }

        if alleles[1..].iter().all(|a| a == &alleles[0]) {
            return Ok(true);
        }

        let mut pos = vcf_rec.pos;
        normalize_alleles_in_place(&mut pos, alleles, chrom_seq);

        if pos != vcf_rec.pos || !alleles_equal_raw(alleles, &vcf_rec.ref_allele, &vcf_rec.alt_raw)
        {
            vcf_rec.pos = pos;
            vcf_rec.ref_allele.clear();
            for &b in &alleles[0] {
                vcf_rec.ref_allele.push(b as char);
            }
            vcf_rec.alt_raw.clear();
            for (i, allele) in alleles[1..].iter().enumerate() {
                if i > 0 {
                    vcf_rec.alt_raw.push(',');
                }
                for &b in allele {
                    vcf_rec.alt_raw.push(b as char);
                }
            }
        }
        Ok(true)
    }

    /// Upgrade an earliest [`Error::UnknownChrom`] to [`Error::ChromNamingMismatch`]
    /// when `had_prior_exact_match` is `false` and `chromMismatchPolicy == "reject"`.
    pub fn resolve_unknown_chrom(&self, err: Error, had_prior_exact_match: bool) -> Error {
        if had_prior_exact_match {
            return err;
        }
        if let Error::UnknownChrom { ref chrom, .. } = err {
            if let Some(ref norm_map) = self.engine.ref_norm_to_min_chrom {
                let norm = normalize_chrom(chrom);
                if let Some(ref_chrom) = norm_map.get(&norm) {
                    return Error::ChromNamingMismatch {
                        vcf_chrom: chrom.clone(),
                        reference_chrom: ref_chrom.clone(),
                    };
                }
            }
        }
        err
    }
}

/// Reusable per-worker allele normalization scratch buffers for [`VcfNormalizeRecordStage::normalize_in_place_shared`].
#[derive(Debug, Default)]
pub struct VcfNormalizeWorkerScratch {
    alleles: Vec<VecDeque<u8>>,
}

impl NormalizeEngine {
    fn finalize<W: Write>(
        mut self,
        header_lines: &[Vec<u8>],
        records_read: u64,
        writer: &mut W,
    ) -> Result<NormalizeReport, Error> {
        if !self.header_written {
            write_vcf_header(writer, header_lines)?;
            self.header_written = true;
        }
        writer.flush().map_err(Error::Io)?;
        Ok(NormalizeReport {
            reference_contigs: self.reference_contigs,
            records_read,
            records_emitted: self.records_emitted,
            records_normalized: self.records_normalized,
            records_skipped: self.records_skipped,
        })
    }
}

/// Normalize plain-text VCF 4.x variants (`variants_reader`) against an explicit
/// plain-text FASTA reference (`reference_reader`) using exact Tan, Abecasis &
/// Kang (2015) Algorithm 1 joint parsimony and left-alignment.
///
/// Time: `O(B_ref + B_v + S_shift)`.
/// Space: `O(B_ref + H + L_max)` (`O(1)` VCF data records resident in memory).
pub fn normalize_vcf<RV: BufRead, RF: BufRead, W: Write>(
    variants_reader: RV,
    reference_reader: RF,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<NormalizeReport, Error> {
    // 1. Parse, uppercase, and index the entire FASTA reference.
    let seq_limits = SeqReaderLimits::new(limits.max_record_bytes);
    let mut fasta_reader = FastaReader::with_limits(reference_reader, seq_limits);
    let mut fasta_rec = FastaRecord::default();
    let mut ref_builder = ReferenceBuilder::new(*limits);

    while fasta_reader
        .read_record(&mut fasta_rec)
        .map_err(Error::SeqIo)?
    {
        let seq = std::mem::take(&mut fasta_rec.seq);
        ref_builder.push_contig(&fasta_rec.header, seq)?;
    }

    let mut engine = ref_builder.finish(*config)?;

    // 2. Open and validate the VCF 4.x header. Defer emitting header until the
    // first accepted record (or clean EOF) so record-0 errors (especially
    // `ChromNamingMismatch`) emit 0 output bytes.
    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader =
        VcfReader::with_limits(variants_reader, vcf_limits).map_err(Error::VcfIo)?;
    let mut vcf_rec = VcfRecord::default();

    while vcf_reader.read_record(&mut vcf_rec).map_err(Error::VcfIo)? {
        let line = vcf_reader.lines_read();
        let rec_idx = vcf_reader.records_read() - 1;
        engine.observe_record(
            &vcf_reader.header().header_lines,
            &vcf_rec,
            vcf_reader.last_line(),
            line,
            rec_idx,
            &mut writer,
        )?;
    }

    let records_read = vcf_reader.records_read();
    engine.finalize(&vcf_reader.header().header_lines, records_read, &mut writer)
}

/// Bounded single-window uppercase reference cache used by [`normalize_vcf_indexed`]
/// so GRCh38 (~3.1 GB FASTA) normalizes in `O(window)` RAM (~64 KiB) with zero
/// whole-genome materialization and bit-for-bit identical output to [`normalize_vcf`].
struct FaiWindowCache {
    chrom: String,
    start: u64,
    bases: Vec<u8>,
}

impl FaiWindowCache {
    const WINDOW_PAD_LEFT: u64 = 4096;
    const WINDOW_SPAN: u64 = 65_536;

    fn new() -> Self {
        Self {
            chrom: String::new(),
            start: 0,
            bases: Vec::new(),
        }
    }

    fn ensure_range<RF: Read + Seek>(
        &mut self,
        fai: &FaiIndex,
        fasta: &mut RF,
        chrom: &str,
        chrom_len: u64,
        start0: u64,
        end0: u64,
    ) -> Result<&[u8], Error> {
        let cached_end = self.start.saturating_add(self.bases.len() as u64);
        if self.chrom != chrom || start0 < self.start || end0 > cached_end {
            let win_start = start0.saturating_sub(Self::WINDOW_PAD_LEFT);
            let min_end = win_start.saturating_add(Self::WINDOW_SPAN);
            let win_end = end0.max(min_end).min(chrom_len);
            self.chrom.clear();
            self.chrom.push_str(chrom);
            self.start = win_start;
            self.bases.clear();
            fai.extract_slice(fasta, chrom, win_start, win_end, &mut self.bases)
                .map_err(map_fai_err)?;
            self.bases.make_ascii_uppercase();
        }
        let rel_start = (start0 - self.start) as usize;
        let rel_end = (end0 - self.start) as usize;
        Ok(&self.bases[rel_start..rel_end])
    }

    fn base_at<RF: Read + Seek>(
        &mut self,
        fai: &FaiIndex,
        fasta: &mut RF,
        chrom: &str,
        chrom_len: u64,
        pos0: u64,
    ) -> Result<u8, Error> {
        let cached_end = self.start.saturating_add(self.bases.len() as u64);
        if self.chrom != chrom || pos0 < self.start || pos0 >= cached_end {
            // Left-alignment moves backward in coordinates, so fetch a 64 KiB
            // block ending just past `pos0`.
            let win_start = pos0.saturating_sub(Self::WINDOW_SPAN - 1);
            let win_end = (pos0 + 1).min(chrom_len);
            self.chrom.clear();
            self.chrom.push_str(chrom);
            self.start = win_start;
            self.bases.clear();
            fai.extract_slice(fasta, chrom, win_start, win_end, &mut self.bases)
                .map_err(map_fai_err)?;
            self.bases.make_ascii_uppercase();
        }
        Ok(self.bases[(pos0 - self.start) as usize])
    }
}

fn map_fai_err(err: FaiError) -> Error {
    match err {
        FaiError::EmptyIndex => Error::EmptyReference,
        FaiError::TooManyContigs { limit } => Error::TooManyReferenceContigs { limit },
        FaiError::DuplicateContig { name, line } => Error::DuplicateChrom {
            chrom: name,
            record: line.saturating_sub(1),
        },
        FaiError::Overflow => Error::Overflow,
        other => Error::Fai(other),
    }
}

fn normalize_alleles_in_place_indexed<RF: Read + Seek>(
    pos: &mut u64,
    alleles: &mut [VecDeque<u8>],
    chrom: &str,
    chrom_len: u64,
    fai: &FaiIndex,
    fasta: &mut RF,
    cache: &mut FaiWindowCache,
) -> Result<(), Error> {
    debug_assert!(alleles.len() >= 2);
    if alleles[1..].iter().all(|a| a == &alleles[0]) {
        return Ok(());
    }

    while let Some(&last_base) = alleles[0].back() {
        if !alleles[1..].iter().all(|a| a.back() == Some(&last_base)) {
            break;
        }
        for allele in alleles.iter_mut() {
            allele.pop_back();
        }
        if alleles.iter().any(VecDeque::is_empty) {
            if *pos == 1 {
                for allele in alleles.iter_mut() {
                    allele.push_back(last_base);
                }
                break;
            }
            *pos -= 1;
            let left_base = cache.base_at(fai, fasta, chrom, chrom_len, *pos - 1)?;
            for allele in alleles.iter_mut() {
                allele.push_front(left_base);
            }
        }
    }

    while let Some(&first_base) = alleles[0].front() {
        if !alleles
            .iter()
            .all(|a| a.len() >= 2 && a.front() == Some(&first_base))
        {
            break;
        }
        for allele in alleles.iter_mut() {
            allele.pop_front();
        }
        *pos += 1;
    }
    Ok(())
}

/// Normalize plain-text VCF 4.x variants (`variants_reader`) against a seekable
/// plain-text FASTA reference (`reference_fasta`) indexed by a SAMtools `.fai`
/// index (`fai_reader`).
///
/// Produces **100% bit-for-bit identical** normalized VCF bytes and
/// [`NormalizeReport`] counts as [`normalize_vcf`], while holding only a
/// bounded `O(window)` (~64 KiB) reference cache in RAM rather than
/// materializing the full FASTA (ADR-0017 Pillar 5; GRCh38-safe).
pub fn normalize_vcf_indexed<RV: BufRead, RF: Read + Seek, RI: BufRead, W: Write>(
    variants_reader: RV,
    mut reference_fasta: RF,
    fai_reader: RI,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<NormalizeReport, Error> {
    let fai = FaiIndex::parse_with_limits(fai_reader, limits.max_records, limits.max_line_bytes)
        .map_err(map_fai_err)?;
    let reference_contigs = fai.len() as u64;

    let ref_norm_to_min_chrom: Option<HashMap<String, String>> =
        if config.chrom_mismatch_policy == ChromMismatchPolicy::Reject {
            let mut map: HashMap<String, String> = HashMap::with_capacity(fai.len());
            for entry in fai.entries() {
                let norm = normalize_chrom(&entry.name);
                match map.get_mut(&norm) {
                    Some(existing) => {
                        if entry.name.as_bytes() < existing.as_bytes() {
                            existing.clear();
                            existing.push_str(&entry.name);
                        }
                    }
                    None => {
                        map.insert(norm, entry.name.clone());
                    }
                }
            }
            Some(map)
        } else {
            None
        };

    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader =
        VcfReader::with_limits(variants_reader, vcf_limits).map_err(Error::VcfIo)?;
    let mut vcf_rec = VcfRecord::default();

    let mut cache = FaiWindowCache::new();
    let mut header_written = false;
    let mut matched_exact = false;
    let mut records_emitted: u64 = 0;
    let mut records_normalized: u64 = 0;
    let mut records_skipped: u64 = 0;
    let mut alleles: Vec<VecDeque<u8>> = Vec::new();

    while vcf_reader.read_record(&mut vcf_rec).map_err(Error::VcfIo)? {
        let line = vcf_reader.lines_read();
        let rec_idx = vcf_reader.records_read() - 1;

        let Some(entry) = fai.get(vcf_rec.chrom.as_str()) else {
            if !matched_exact {
                if let Some(ref norm_map) = ref_norm_to_min_chrom {
                    let norm = normalize_chrom(&vcf_rec.chrom);
                    if let Some(ref_chrom) = norm_map.get(&norm) {
                        return Err(Error::ChromNamingMismatch {
                            vcf_chrom: vcf_rec.chrom.clone(),
                            reference_chrom: ref_chrom.clone(),
                        });
                    }
                }
            }
            return Err(Error::UnknownChrom {
                chrom: vcf_rec.chrom.clone(),
                line,
                record: rec_idx,
            });
        };
        matched_exact = true;

        let start0 = vcf_rec.pos - 1;
        let ref_len = vcf_rec.ref_allele.len() as u64;
        let end0 = start0.checked_add(ref_len).ok_or(Error::Overflow)?;
        let chrom_size = entry.length;
        if end0 > chrom_size {
            return Err(Error::CoordinateOutOfBounds {
                chrom: vcf_rec.chrom.clone(),
                pos: vcf_rec.pos,
                ref_len,
                chrom_size,
                line,
                record: rec_idx,
            });
        }

        let ref_slice = cache.ensure_range(
            &fai,
            &mut reference_fasta,
            &entry.name,
            chrom_size,
            start0,
            end0,
        )?;
        let mismatch_offset = vcf_rec
            .ref_allele
            .bytes()
            .zip(ref_slice.iter())
            .position(|(v, &r)| v.to_ascii_uppercase() != r);
        if let Some(offset) = mismatch_offset {
            match config.ref_mismatch_policy {
                RefMismatchPolicy::Reject => {
                    return Err(Error::RefMismatch {
                        chrom: vcf_rec.chrom.clone(),
                        pos: vcf_rec.pos,
                        ref_len,
                        first_mismatch_offset: offset as u64,
                        line,
                        record: rec_idx,
                    });
                }
                RefMismatchPolicy::Skip => {
                    records_skipped += 1;
                    continue;
                }
            }
        }

        if !header_written {
            write_vcf_header(&mut writer, &vcf_reader.header().header_lines)?;
            header_written = true;
        }

        let all_nucleotide = vcf_rec.alt_raw != "."
            && is_nucleotide_allele(&vcf_rec.ref_allele)
            && vcf_rec.alt_alleles().all(is_nucleotide_allele);

        if !all_nucleotide {
            writer
                .write_all(vcf_reader.last_line())
                .map_err(Error::Io)?;
            writer.write_all(b"\n").map_err(Error::Io)?;
            records_emitted += 1;
            continue;
        }

        alleles.clear();
        alleles.push(
            vcf_rec
                .ref_allele
                .bytes()
                .map(|b| b.to_ascii_uppercase())
                .collect(),
        );
        for alt in vcf_rec.alt_alleles() {
            alleles.push(alt.bytes().map(|b| b.to_ascii_uppercase()).collect());
        }

        if alleles[1..].iter().all(|a| a == &alleles[0]) {
            writer
                .write_all(vcf_reader.last_line())
                .map_err(Error::Io)?;
            writer.write_all(b"\n").map_err(Error::Io)?;
            records_emitted += 1;
            continue;
        }

        let mut pos = vcf_rec.pos;
        normalize_alleles_in_place_indexed(
            &mut pos,
            &mut alleles,
            &entry.name,
            chrom_size,
            &fai,
            &mut reference_fasta,
            &mut cache,
        )?;

        if pos == vcf_rec.pos && alleles_equal_raw(&alleles, &vcf_rec.ref_allele, &vcf_rec.alt_raw)
        {
            writer
                .write_all(vcf_reader.last_line())
                .map_err(Error::Io)?;
            writer.write_all(b"\n").map_err(Error::Io)?;
        } else {
            write_normalized_record(&mut writer, vcf_reader.last_line(), pos, &alleles)?;
            records_normalized += 1;
        }
        records_emitted += 1;
    }

    if !header_written {
        write_vcf_header(&mut writer, &vcf_reader.header().header_lines)?;
    }

    writer.flush().map_err(Error::Io)?;

    Ok(NormalizeReport {
        reference_contigs,
        records_read: vcf_reader.records_read(),
        records_emitted,
        records_normalized,
        records_skipped,
    })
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

fn map_push_seq_err(err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(e) => Error::SeqIo(e),
        PushSeqError::Callback(e) => e,
    }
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
            let mut inbox = self.inbox.lock().expect("vcf-normalize line feed poisoned");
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

enum VcfNormalizePhase {
    ReceivingReference {
        config: Config,
        limits: Limits,
        decoder: Box<PushSeqDecoder>,
        builder: Box<ReferenceBuilder>,
    },
    VariantsHeader {
        engine: Box<NormalizeEngine>,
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
        engine: Box<NormalizeEngine>,
        vcf_limits: VcfIoLimits,
        body: Box<VcfStreamBody>,
    },
    Finished(NormalizeReport),
    Poisoned,
}

/// Push-based incremental `moonwater.vcf-normalize` session (`moonwater-stream-v1`).
///
/// Ingests port `reference` (plain-text FASTA) directly into the uppercase contig
/// map via [`moonwater_seqio::PushSeqDecoder`] without retaining a raw FASTA copy,
/// then streams port `variants` (plain-text VCF 4.x) line-by-line during
/// [`Self::push_variants`], emitting the validated header and normalized records
/// incrementally in `O(1)` per record with 100% byte-for-byte parity with
/// [`normalize_vcf`].
pub struct VcfNormalizeStream {
    phase: VcfNormalizePhase,
}

impl VcfNormalizeStream {
    /// Construct a push-streaming normalization session.
    pub fn new(config: Config, limits: Limits) -> Self {
        let seq_limits = SeqReaderLimits::new(limits.max_record_bytes);
        Self {
            phase: VcfNormalizePhase::ReceivingReference {
                config,
                limits,
                decoder: Box::new(PushSeqDecoder::with_limits(SeqFormat::Fasta, seq_limits)),
                builder: Box::new(ReferenceBuilder::new(limits)),
            },
        }
    }

    /// Push a chunk of plain-text FASTA bytes to port `reference`.
    pub fn push_reference(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfNormalizePhase::Poisoned);
        match phase {
            VcfNormalizePhase::ReceivingReference {
                config,
                limits,
                mut decoder,
                mut builder,
            } => {
                decoder
                    .push(chunk, &mut |rec: &SeqRecord| {
                        builder.push_contig(rec.header(), rec.seq().to_vec())
                    })
                    .map_err(map_push_seq_err)?;
                self.phase = VcfNormalizePhase::ReceivingReference {
                    config,
                    limits,
                    decoder,
                    builder,
                };
                Ok(())
            }
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "cannot push port `reference` after reference EOF".to_string(),
                ))
            }
        }
    }

    /// Signal EOF on port `reference`, finalize the contig index (checking
    /// [`Error::EmptyReference`] and preparing canonical mismatch detection),
    /// drop the FASTA decoder buffers, and prepare to stream port `variants`.
    pub fn end_reference(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfNormalizePhase::Poisoned);
        match phase {
            VcfNormalizePhase::ReceivingReference {
                config,
                limits,
                mut decoder,
                mut builder,
            } => {
                decoder
                    .finish(&mut |rec: &SeqRecord| {
                        builder.push_contig(rec.header(), rec.seq().to_vec())
                    })
                    .map_err(map_push_seq_err)?;
                drop(decoder);
                let engine = builder.finish(config)?;
                let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
                self.phase = VcfNormalizePhase::VariantsHeader {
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
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `reference` has already reached EOF".to_string(),
                ))
            }
        }
    }

    fn drain_body_lines<W: Write>(
        body: &mut VcfStreamBody,
        engine: &mut NormalizeEngine,
        out: &mut W,
    ) -> Result<(), Error> {
        while body
            .reader
            .read_record(&mut body.record)
            .map_err(Error::VcfIo)?
        {
            let line = body.reader.lines_read();
            let rec_idx = body.reader.records_read() - 1;
            engine.observe_record(
                &body.reader.header().header_lines,
                &body.record,
                body.reader.last_line(),
                line,
                rec_idx,
                out,
            )?;
        }
        Ok(())
    }

    /// Push a chunk of plain-text VCF 4.x bytes to port `variants`, emitting the
    /// validated header (once the first accepted record is seen) and normalized
    /// variant rows incrementally to `out`.
    pub fn push_variants<W: Write>(&mut self, mut chunk: &[u8], out: &mut W) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfNormalizePhase::Poisoned);
        if !matches!(
            phase,
            VcfNormalizePhase::VariantsHeader { .. } | VcfNormalizePhase::VariantsBody { .. }
        ) {
            self.phase = phase;
            return Err(Error::InvalidConfig(
                "port `variants` is not active".to_string(),
            ));
        }
        match Self::push_variants_phase(phase, &mut chunk, out) {
            Ok(next_phase) => {
                self.phase = next_phase;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn push_variants_phase<W: Write>(
        mut phase: VcfNormalizePhase,
        chunk: &mut &[u8],
        out: &mut W,
    ) -> Result<VcfNormalizePhase, Error> {
        while !chunk.is_empty() {
            match phase {
                VcfNormalizePhase::VariantsHeader {
                    engine,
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
                            return Ok(VcfNormalizePhase::VariantsHeader {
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
                                         header_bytes: &mut usize|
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
                        )?;
                        if let Some(body) = transition {
                            phase = VcfNormalizePhase::VariantsBody {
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
                        )?;
                        *chunk = &chunk[consumed..];
                        if let Some(body) = transition {
                            phase = VcfNormalizePhase::VariantsBody {
                                engine,
                                vcf_limits,
                                body,
                            };
                            continue;
                        }
                    }

                    phase = VcfNormalizePhase::VariantsHeader {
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

                VcfNormalizePhase::VariantsBody {
                    mut engine,
                    vcf_limits,
                    mut body,
                } => {
                    let max_line = vcf_limits.max_line_bytes;
                    let bytes = *chunk;
                    *chunk = &[];

                    let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
                        {
                            let mut buf =
                                body.inbox.lock().expect("vcf-normalize line feed poisoned");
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
                                let mut buf =
                                    body.inbox.lock().expect("vcf-normalize line feed poisoned");
                                buf.extend_from_slice(&body.pending_line);
                                buf.extend_from_slice(&tail[..take]);
                            }
                            body.pending_line.clear();
                            Self::drain_body_lines(&mut body, &mut engine, out)?;
                        } else {
                            body.pending_line.extend_from_slice(tail);
                        }
                    }

                    phase = VcfNormalizePhase::VariantsBody {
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

    /// Signal EOF on port `variants`, validate any trailing line, emit the
    /// deferred VCF header when no data records were emitted, and record the
    /// final [`NormalizeReport`].
    pub fn end_variants<W: Write>(&mut self, out: &mut W) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfNormalizePhase::Poisoned);
        match phase {
            VcfNormalizePhase::VariantsHeader {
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
                self.phase = VcfNormalizePhase::Finished(report);
                Ok(())
            }
            VcfNormalizePhase::VariantsBody {
                mut engine,
                mut body,
                ..
            } => {
                if !body.pending_line.is_empty() {
                    {
                        let mut buf = body.inbox.lock().expect("vcf-normalize line feed poisoned");
                        buf.extend_from_slice(&body.pending_line);
                    }
                    body.pending_line.clear();
                    Self::drain_body_lines(&mut body, &mut engine, out)?;
                }
                let records_read = body.reader.records_read();
                let report =
                    engine.finalize(&body.reader.header().header_lines, records_read, out)?;
                self.phase = VcfNormalizePhase::Finished(report);
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "port `variants` is not active".to_string(),
            )),
        }
    }

    /// Return the final [`NormalizeReport`] after both `reference` and `variants` reached EOF.
    pub fn finish(self) -> Result<NormalizeReport, Error> {
        match self.phase {
            VcfNormalizePhase::Finished(report) => Ok(report),
            _ => Err(Error::InvalidConfig(
                "cannot finish vcf-normalize stream before both `reference` and `variants` reach EOF"
                    .to_string(),
            )),
        }
    }
}

/// Parse scientific configuration JSON for `moonwater.vcf-normalize` v1.0.0.
///
/// Requires an exact JSON object containing `"refMismatchPolicy"` (`"reject"`
/// or `"skip"`) and `"chromMismatchPolicy"` (`"reject"` or `"ignore"`). Rejects
/// missing keys, unknown keys, duplicate keys, non-string values, non-object
/// JSON, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut ref_mismatch_policy: Option<RefMismatchPolicy> = None;
    let mut chrom_mismatch_policy: Option<ChromMismatchPolicy> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "refMismatchPolicy" => {
                    if ref_mismatch_policy.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `refMismatchPolicy`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    ref_mismatch_policy = Some(RefMismatchPolicy::parse(&raw)?);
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

    let ref_mismatch_policy = ref_mismatch_policy.ok_or_else(|| {
        Error::InvalidConfig("missing required key `refMismatchPolicy`".to_string())
    })?;
    let chrom_mismatch_policy = chrom_mismatch_policy.ok_or_else(|| {
        Error::InvalidConfig("missing required key `chromMismatchPolicy`".to_string())
    })?;
    Ok(Config::new(ref_mismatch_policy, chrom_mismatch_policy))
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
