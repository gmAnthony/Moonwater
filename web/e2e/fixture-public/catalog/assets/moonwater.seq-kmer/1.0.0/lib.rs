//! Moonwater Microtool: `moonwater.seq-kmer`
//! Version: `1.0.0`
//! Contract: `specs/tools/seq-kmer-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `sequences` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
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
//! use moonwater_seq_kmer::{
//!     count_kmers, Alphabet, AmbiguousBasePolicy, Config, Format, Limits,
//! };
//!
//! let fasta: &[u8] = b">c1\nACGTnTTT\n>c2\naaa\n";
//! let config = Config {
//!     format: Format::Fasta,
//!     alphabet: Alphabet::Dna,
//!     k: 3,
//!     canonical: true,
//!     ambiguous_base_policy: AmbiguousBasePolicy::Skip,
//!     min_count: 1,
//! };
//! let result = count_kmers(fasta, &config, &Limits::default())?;
//! assert_eq!(result.total_kmers, 4);
//! assert_eq!(result.distinct_kmers, 2);
//! assert_eq!(result.skipped_bases, 1);
//! assert_eq!(result.kmers[0].kmer, "AAA");
//! assert_eq!(result.kmers[0].count, 2);
//! assert_eq!(result.kmers[1].kmer, "ACG");
//! assert_eq!(result.kmers[1].count, 2);
//! # Ok::<(), moonwater_seq_kmer::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::io::BufRead;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastqReader,
    FastqRecord, Format as PushFormat, PushSeqDecoder, PushSeqError, ReaderLimits,
};

/// Input sequence format. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fasta,
    Fastq,
}

impl Format {
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Fasta => "fasta",
            Format::Fastq => "fastq",
        }
    }
}

/// 4-base nucleic-acid alphabet. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alphabet {
    /// DNA (`A/C/G/T`, case-insensitive).
    Dna,
    /// RNA (`A/C/G/U`, case-insensitive).
    Rna,
}

impl Alphabet {
    pub const fn as_str(self) -> &'static str {
        match self {
            Alphabet::Dna => "dna",
            Alphabet::Rna => "rna",
        }
    }

    const fn decode_bases(self) -> [u8; 4] {
        match self {
            Alphabet::Dna => *b"ACGT",
            Alphabet::Rna => *b"ACGU",
        }
    }
}

/// Policy for sequence bytes outside the 4-base alphabet (`N`, IUPAC ambiguity codes, gaps, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmbiguousBasePolicy {
    /// Break k-mer windows across ambiguous bases (standard Jellyfish/KMC behavior).
    Skip,
    /// Fail immediately with `Error::InvalidBase` (exit code 2).
    Reject,
}

impl AmbiguousBasePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            AmbiguousBasePolicy::Skip => "skip",
            AmbiguousBasePolicy::Reject => "reject",
        }
    }
}

/// Scientific configuration for `moonwater.seq-kmer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    pub alphabet: Alphabet,
    /// Exact k-mer length (`1..=31`).
    pub k: usize,
    /// Collapse each k-mer with its reverse-complement, retaining the lexicographically smaller form.
    pub canonical: bool,
    pub ambiguous_base_policy: AmbiguousBasePolicy,
    /// Inclusive minimum occurrence count required for emission in `kmers`.
    pub min_count: u64,
}

impl Config {
    pub const MAX_K: usize = 31;
    pub const MAX_MIN_COUNT: u64 = 1_000_000_000;

    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.k == 0 || self.k > Self::MAX_K {
            return Err(Error::InvalidConfig(format!(
                "k must be an integer from 1 through {}",
                Self::MAX_K
            )));
        }
        if self.min_count == 0 || self.min_count > Self::MAX_MIN_COUNT {
            return Err(Error::InvalidConfig(format!(
                "minCount must be an integer from 1 through {}",
                Self::MAX_MIN_COUNT
            )));
        }
        Ok(())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: Format::Fasta,
            alphabet: Alphabet::Dna,
            k: 21,
            canonical: true,
            ambiguous_base_policy: AmbiguousBasePolicy::Skip,
            min_count: 1,
        }
    }
}

/// Execution limits (Article 4 & 6). Bound memory and concurrency without changing scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single record by `moonwater-seqio`.
    pub max_record_bytes: usize,
    /// Maximum distinct k-mer keys held in the in-memory count map.
    pub max_distinct_kmers: usize,
    /// Explicit worker thread count (`>= 1`). Default `1` uses the single-threaded fast path.
    pub threads: usize,
}

impl Limits {
    /// Default cap on distinct k-mers for native execution.
    pub const DEFAULT_MAX_DISTINCT_KMERS: usize = 10_000_000;
    /// Default explicit worker thread count (single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    pub const fn new(max_record_bytes: usize, max_distinct_kmers: usize) -> Self {
        Self {
            max_record_bytes,
            max_distinct_kmers,
            threads: Self::DEFAULT_THREADS,
        }
    }

    /// Return a copy of these limits with an explicit worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(
            ReaderLimits::DEFAULT_MAX_RECORD_BYTES,
            Self::DEFAULT_MAX_DISTINCT_KMERS,
        )
    }
}

/// One emitted k-mer entry (uppercase ASCII string + exact occurrence count).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmerEntry {
    pub kmer: String,
    pub count: u64,
}

/// Exact k-mer counting result emitted by `moonwater.seq-kmer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmerCounts {
    pub alphabet: Alphabet,
    pub k: usize,
    pub canonical: bool,
    pub min_count: u64,
    pub record_count: u64,
    pub total_kmers: u64,
    pub distinct_kmers: u64,
    pub emitted_kmers: u64,
    pub skipped_bases: u64,
    pub kmers: Vec<KmerEntry>,
}

/// Append a base-10 ASCII `u64` directly to `out` without `core::fmt` overhead.
#[inline]
fn push_u64(out: &mut Vec<u8>, mut n: u64) {
    if n < 10 {
        out.push(b'0' + n as u8);
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while n > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    out.extend_from_slice(&buf[i..]);
}

impl KmerCounts {
    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys, `kmers`
    /// array sorted ascending by uppercase `kmer`, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        // Each entry is `{"count":<digits>,"kmer":"<k bytes>"},` (~k + 24 bytes for small counts).
        let capacity =
            256usize.saturating_add(self.kmers.len().saturating_mul(self.k.saturating_add(24)));
        let mut out = Vec::with_capacity(capacity);
        out.extend_from_slice(b"{\"alphabet\":\"");
        out.extend_from_slice(self.alphabet.as_str().as_bytes());
        out.extend_from_slice(b"\",\"canonical\":");
        out.extend_from_slice(if self.canonical { b"true" } else { b"false" });
        out.extend_from_slice(b",\"distinctKmers\":");
        push_u64(&mut out, self.distinct_kmers);
        out.extend_from_slice(b",\"emittedKmers\":");
        push_u64(&mut out, self.emitted_kmers);
        out.extend_from_slice(b",\"k\":");
        push_u64(&mut out, self.k as u64);
        out.extend_from_slice(b",\"kmers\":[");
        let mut iter = self.kmers.iter();
        if let Some(first) = iter.next() {
            out.extend_from_slice(b"{\"count\":");
            push_u64(&mut out, first.count);
            out.extend_from_slice(b",\"kmer\":\"");
            out.extend_from_slice(first.kmer.as_bytes());
            out.extend_from_slice(b"\"}");
            for entry in iter {
                out.extend_from_slice(b",{\"count\":");
                push_u64(&mut out, entry.count);
                out.extend_from_slice(b",\"kmer\":\"");
                out.extend_from_slice(entry.kmer.as_bytes());
                out.extend_from_slice(b"\"}");
            }
        }
        out.extend_from_slice(b"],\"minCount\":");
        push_u64(&mut out, self.min_count);
        out.extend_from_slice(b",\"recordCount\":");
        push_u64(&mut out, self.record_count);
        out.extend_from_slice(b",\"skippedBases\":");
        push_u64(&mut out, self.skipped_bases);
        out.extend_from_slice(b",\"totalKmers\":");
        push_u64(&mut out, self.total_kmers);
        out.push(b'}');
        out
    }
}

/// Structured error returned by `moonwater.seq-kmer`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA/FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// Sequence byte outside the 4-base DNA/RNA alphabet under `AmbiguousBasePolicy::Reject`.
    InvalidBase {
        alphabet: Alphabet,
        byte: u8,
        record: u64,
        position: usize,
    },
    /// Distinct k-mer count exceeded `Limits::max_distinct_kmers`.
    TooManyDistinctKmers { limit: usize },
    /// Cumulative k-mer count overflowed `u64`.
    CountOverflow,
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::TooManyDistinctKmers { .. } | Error::CountOverflow => true,
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            Error::InvalidBase { .. } | Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidBase {
                alphabet,
                byte,
                record,
                position,
            } => write!(
                f,
                "base '{}' (0x{byte:02X}) at record {record} position {position} is outside the 4-base {} alphabet",
                *byte as char,
                alphabet.as_str()
            ),
            Error::TooManyDistinctKmers { limit } => {
                write!(f, "distinct k-mer count exceeds execution limit ({limit})")
            }
            Error::CountOverflow => write!(f, "k-mer count overflowed u64"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidBase { .. }
            | Error::TooManyDistinctKmers { .. }
            | Error::CountOverflow
            | Error::InvalidConfig(_) => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

const fn build_base_table(t_or_u: u8) -> [u8; 256] {
    let mut table = [0xFFu8; 256];
    table[b'A' as usize] = 0;
    table[b'a' as usize] = 0;
    table[b'C' as usize] = 1;
    table[b'c' as usize] = 1;
    table[b'G' as usize] = 2;
    table[b'g' as usize] = 2;
    table[t_or_u as usize] = 3;
    table[(t_or_u + 32) as usize] = 3;
    table
}

const DNA_BASE_TABLE: [u8; 256] = build_base_table(b'T');
const RNA_BASE_TABLE: [u8; 256] = build_base_table(b'U');

/// Fast, deterministic 64-bit `BuildHasher` tailored for 2-bit-packed k-mer keys.
///
/// Uses a bijective xorshift-multiply-xorshift permutation on `write_u64` that
/// mixes both high and low key bits into both the low bucket-index bits and the
/// top 7 SwissTable control-tag bits in 3 integer ops, without SipHash's per-byte
/// overhead. Emitted output order is independent of hash iteration order because
/// `KmerAccumulator::finish` sorts all emitted entries strictly by numeric packed
/// `u64` key before decoding.
#[derive(Clone, Copy, Default)]
struct KmerBuildHasher;

impl BuildHasher for KmerBuildHasher {
    type Hasher = KmerHasher;

    #[inline(always)]
    fn build_hasher(&self) -> Self::Hasher {
        KmerHasher(0)
    }
}

struct KmerHasher(u64);

impl Hasher for KmerHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        // Fallback for non-`u64` callers (unused by `HashMap<u64, u64, KmerBuildHasher>`).
        let mut h = self.0;
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        self.0 = mix_u64(h);
    }

    #[inline(always)]
    fn write_u64(&mut self, key: u64) {
        self.0 = mix_u64(key);
    }

    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }
}

/// Bijective 64-bit permutation (xorshift -> odd golden-ratio multiply -> xorshift).
///
/// Each step is invertible mod 2^64, so distinct `u64` keys never collide in 64-bit
/// hash space while achieving strong bit mixing across both low and high bits of
/// 2-bit-packed k-mers (`k = 1..=31`).
#[inline(always)]
const fn mix_u64(key: u64) -> u64 {
    let x = (key ^ (key >> 31)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^ (x >> 29)
}

/// Decode a 2-bit packed `u64` k-mer (`k <= Config::MAX_K`) into a stack buffer.
#[inline]
fn decode_kmer_into(
    mut packed: u64,
    k: usize,
    bases: [u8; 4],
    buf: &mut [u8; Config::MAX_K],
) -> &str {
    let slice = &mut buf[..k];
    for slot in slice.iter_mut().rev() {
        *slot = bases[(packed & 0b11) as usize];
        packed >>= 2;
    }
    // SAFETY-free UTF-8 conversion: all bytes are ASCII `A`, `C`, `G`, `T`, or `U`.
    std::str::from_utf8(slice).expect("ASCII k-mer bytes are valid UTF-8")
}

/// Decode a 2-bit packed `u64` k-mer into uppercase ASCII (`A/C/G/T` or `A/C/G/U`).
pub fn decode_kmer(packed: u64, k: usize, alphabet: Alphabet) -> String {
    let bases = alphabet.decode_bases();
    if k <= Config::MAX_K {
        let mut buf = [0u8; Config::MAX_K];
        return decode_kmer_into(packed, k, bases, &mut buf).to_owned();
    }
    let mut bytes = Vec::with_capacity(k);
    for i in (0..k).rev() {
        let code = ((packed >> (2 * i)) & 0b11) as usize;
        bytes.push(bases[code]);
    }
    // SAFETY-free UTF-8 conversion: all bytes are ASCII `A`, `C`, `G`, `T`, or `U`.
    String::from_utf8(bytes).expect("ASCII k-mer bytes are valid UTF-8")
}

/// Sort `(packed_kmer, count)` pairs ascending by `packed_kmer` (`2 * k <= 62` bits).
///
/// Uses insertion sort for tiny tables (`<= 32` entries, zero scratch allocation)
/// and an 8-bit LSD radix sort with a single upfront histogram pass for larger
/// tables. Because `A=00 < C=01 < G=10 < T/U=11`, unsigned numeric order equals
/// exact lexicographical ASCII order.
fn sort_kmer_pairs(pairs: &mut [(u64, u64)], k: usize) {
    let n = pairs.len();
    if n <= 32 {
        for i in 1..n {
            let mut j = i;
            while j > 0 && pairs[j - 1].0 > pairs[j].0 {
                pairs.swap(j - 1, j);
                j -= 1;
            }
        }
        return;
    }

    let passes = (2 * k).div_ceil(8);
    let mut hists = [[0usize; 256]; 8];
    for &(packed, _) in pairs.iter() {
        for (pass, hist) in hists[..passes].iter_mut().enumerate() {
            hist[((packed >> (pass * 8)) & 0xFF) as usize] += 1;
        }
    }

    let mut scratch = vec![(0u64, 0u64); n];
    let mut src_is_pairs = true;
    for (pass, hist) in hists[..passes].iter_mut().enumerate() {
        if hist.contains(&n) {
            continue;
        }
        let mut sum = 0usize;
        for c in hist.iter_mut() {
            let prev = *c;
            *c = sum;
            sum += prev;
        }
        let shift = pass * 8;
        let (src, dst) = if src_is_pairs {
            (&*pairs, &mut scratch[..])
        } else {
            (&scratch[..], &mut *pairs)
        };
        for &item in src {
            let bucket = ((item.0 >> shift) & 0xFF) as usize;
            let pos = hist[bucket];
            hist[bucket] = pos + 1;
            dst[pos] = item;
        }
        src_is_pairs = !src_is_pairs;
    }
    if !src_is_pairs {
        pairs.copy_from_slice(&scratch);
    }
}

#[inline(always)]
fn increment_kmer(
    counts: &mut HashMap<u64, u64, KmerBuildHasher>,
    key: u64,
    max_distinct: usize,
) -> Result<(), Error> {
    if let Some(slot) = counts.get_mut(&key) {
        *slot += 1;
        return Ok(());
    }
    if counts.len() >= max_distinct {
        return Err(Error::TooManyDistinctKmers {
            limit: max_distinct,
        });
    }
    counts.insert(key, 1);
    Ok(())
}

struct KmerAccumulator {
    table: &'static [u8; 256],
    alphabet: Alphabet,
    k: usize,
    mask: u64,
    rc_shift: usize,
    canonical: bool,
    policy: AmbiguousBasePolicy,
    max_distinct_kmers: usize,
    counts: HashMap<u64, u64, KmerBuildHasher>,
    record_count: u64,
    total_kmers: u64,
    skipped_bases: u64,
}

impl KmerAccumulator {
    fn new(config: &Config, limits: &Limits) -> Self {
        let table = match config.alphabet {
            Alphabet::Dna => &DNA_BASE_TABLE,
            Alphabet::Rna => &RNA_BASE_TABLE,
        };
        let mask = (1u64 << (2 * config.k)) - 1;
        let rc_shift = 2 * (config.k - 1);
        Self {
            table,
            alphabet: config.alphabet,
            k: config.k,
            mask,
            rc_shift,
            canonical: config.canonical,
            policy: config.ambiguous_base_policy,
            max_distinct_kmers: limits.max_distinct_kmers,
            counts: HashMap::with_hasher(KmerBuildHasher),
            record_count: 0,
            total_kmers: 0,
            skipped_bases: 0,
        }
    }

    #[inline]
    fn push_record(&mut self, seq: &[u8]) -> Result<(), Error> {
        self.push_record_at(seq, self.record_count)
    }

    fn push_record_at(&mut self, seq: &[u8], record_idx: u64) -> Result<(), Error> {
        // Because every counted k-mer increments `total_kmers` by 1 and at most `seq.len()`
        // k-mers can arise from this record, neither `total_kmers` nor any per-key count can
        // overflow `u64` when `seq.len() <= u64::MAX - self.total_kmers`.
        if (seq.len() as u64) > (u64::MAX - self.total_kmers) {
            return self.push_record_checked_at(seq, record_idx);
        }

        let table = self.table;
        let alphabet = self.alphabet;
        let k = self.k;
        let mask = self.mask;
        let rc_shift = self.rc_shift;
        let reject_ambiguous = self.policy == AmbiguousBasePolicy::Reject;
        let max_distinct = self.max_distinct_kmers;
        let counts = &mut self.counts;

        let mut fwd: u64 = 0;
        let mut rc: u64 = 0;
        let mut valid_run: usize = 0;
        let mut record_kmers: u64 = 0;
        let mut skipped: u64 = 0;

        if self.canonical {
            for (position, &byte) in seq.iter().enumerate() {
                let code = table[byte as usize];
                if code == 0xFF {
                    if reject_ambiguous {
                        return Err(Error::InvalidBase {
                            alphabet,
                            byte,
                            record: record_idx,
                            position,
                        });
                    }
                    fwd = 0;
                    rc = 0;
                    valid_run = 0;
                    skipped += 1;
                    continue;
                }

                let c = u64::from(code);
                fwd = ((fwd << 2) | c) & mask;
                rc = (rc >> 2) | ((c ^ 3) << rc_shift);
                valid_run += 1;

                if valid_run >= k {
                    increment_kmer(counts, fwd.min(rc), max_distinct)?;
                    record_kmers += 1;
                }
            }
        } else {
            for (position, &byte) in seq.iter().enumerate() {
                let code = table[byte as usize];
                if code == 0xFF {
                    if reject_ambiguous {
                        return Err(Error::InvalidBase {
                            alphabet,
                            byte,
                            record: record_idx,
                            position,
                        });
                    }
                    fwd = 0;
                    valid_run = 0;
                    skipped += 1;
                    continue;
                }

                let c = u64::from(code);
                fwd = ((fwd << 2) | c) & mask;
                valid_run += 1;

                if valid_run >= k {
                    increment_kmer(counts, fwd, max_distinct)?;
                    record_kmers += 1;
                }
            }
        }

        self.total_kmers += record_kmers;
        self.skipped_bases += skipped;
        self.record_count += 1;
        Ok(())
    }

    #[cold]
    fn push_record_checked_at(&mut self, seq: &[u8], record_idx: u64) -> Result<(), Error> {
        let reject_ambiguous = self.policy == AmbiguousBasePolicy::Reject;
        let mut fwd: u64 = 0;
        let mut rc: u64 = 0;
        let mut valid_run: usize = 0;

        for (position, &byte) in seq.iter().enumerate() {
            let code = self.table[byte as usize];
            if code == 0xFF {
                if reject_ambiguous {
                    return Err(Error::InvalidBase {
                        alphabet: self.alphabet,
                        byte,
                        record: record_idx,
                        position,
                    });
                }
                fwd = 0;
                rc = 0;
                valid_run = 0;
                self.skipped_bases += 1;
                continue;
            }

            let c = u64::from(code);
            fwd = ((fwd << 2) | c) & self.mask;
            rc = (rc >> 2) | ((c ^ 3) << self.rc_shift);
            valid_run += 1;

            if valid_run >= self.k {
                let key = if self.canonical { fwd.min(rc) } else { fwd };
                self.total_kmers = self
                    .total_kmers
                    .checked_add(1)
                    .ok_or(Error::CountOverflow)?;
                if let Some(slot) = self.counts.get_mut(&key) {
                    *slot = slot.checked_add(1).ok_or(Error::CountOverflow)?;
                } else {
                    if self.counts.len() >= self.max_distinct_kmers {
                        return Err(Error::TooManyDistinctKmers {
                            limit: self.max_distinct_kmers,
                        });
                    }
                    self.counts.insert(key, 1);
                }
            }
        }

        self.record_count += 1;
        Ok(())
    }

    fn merge_from(&mut self, other: KmerAccumulator) -> Result<(), Error> {
        self.record_count = self
            .record_count
            .checked_add(other.record_count)
            .ok_or(Error::CountOverflow)?;
        self.total_kmers = self
            .total_kmers
            .checked_add(other.total_kmers)
            .ok_or(Error::CountOverflow)?;
        self.skipped_bases = self
            .skipped_bases
            .checked_add(other.skipped_bases)
            .ok_or(Error::CountOverflow)?;

        for (key, count) in other.counts {
            if let Some(slot) = self.counts.get_mut(&key) {
                *slot = slot.checked_add(count).ok_or(Error::CountOverflow)?;
            } else {
                if self.counts.len() >= self.max_distinct_kmers {
                    return Err(Error::TooManyDistinctKmers {
                        limit: self.max_distinct_kmers,
                    });
                }
                self.counts.insert(key, count);
            }
        }
        Ok(())
    }

    fn finish(self, min_count: u64) -> KmerCounts {
        let distinct_kmers = self.counts.len() as u64;
        let mut pairs: Vec<(u64, u64)> = if min_count <= 1 {
            let mut v = Vec::with_capacity(self.counts.len());
            v.extend(self.counts);
            v
        } else {
            self.counts
                .into_iter()
                .filter(|&(_, count)| count >= min_count)
                .collect()
        };
        // Because A=00 < C=01 < G=10 < T/U=11, numeric u64 order equals exact lexicographical ASCII order.
        sort_kmer_pairs(&mut pairs, self.k);
        let bases = self.alphabet.decode_bases();
        let mut buf = [0u8; Config::MAX_K];
        let mut kmers = Vec::with_capacity(pairs.len());
        for (packed, count) in pairs {
            let kmer = decode_kmer_into(packed, self.k, bases, &mut buf).to_owned();
            kmers.push(KmerEntry { kmer, count });
        }
        let emitted_kmers = kmers.len() as u64;
        KmerCounts {
            alphabet: self.alphabet,
            k: self.k,
            canonical: self.canonical,
            min_count,
            record_count: self.record_count,
            total_kmers: self.total_kmers,
            distinct_kmers,
            emitted_kmers,
            skipped_bases: self.skipped_bases,
            kmers,
        }
    }
}

/// Target sequence bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;

#[cfg(not(target_arch = "wasm32"))]
struct SeqBatch {
    first_record: u64,
    data: Vec<u8>,
    ends: Vec<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SeqBatch {
    fn with_capacity(bytes: usize) -> Self {
        Self {
            first_record: 0,
            data: Vec::with_capacity(bytes),
            ends: Vec::with_capacity(2048),
        }
    }

    fn reset(&mut self, first_record: u64) {
        self.first_record = first_record;
        self.data.clear();
        self.ends.clear();
    }

    fn push(&mut self, seq: &[u8]) {
        self.data.extend_from_slice(seq);
        self.ends.push(self.data.len());
    }
}

/// Deterministic parallel k-mer reducer (`Limits::threads > 1`, ADR-0006 Pattern 1).
///
/// The calling thread parses records sequentially (so `R` requires no `Send` bound)
/// into flat recycled batches sent over a bounded `sync_channel` (`2 * threads`
/// capacity). `threads` scoped workers pull batches via `Arc<Mutex<Receiver>>`,
/// accumulate thread-local k-mer maps, track the exact earliest failing `record_idx`,
/// and merge deterministically before numeric radix sort.
#[cfg(not(target_arch = "wasm32"))]
fn count_kmers_parallel<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<KmerCounts, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    let threads = limits.threads;
    let channel_cap = threads.saturating_mul(2).max(2);
    let (work_tx, work_rx) = mpsc::sync_channel::<SeqBatch>(channel_cap);
    let work_rx = Arc::new(Mutex::new(work_rx));
    let (recycle_tx, recycle_rx) =
        mpsc::sync_channel::<SeqBatch>(channel_cap.saturating_add(threads));
    let earliest_error = Arc::new(AtomicU64::new(u64::MAX));
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);

    let (reader_err, mut worker_results) = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error);
            handles.push(scope.spawn(move || {
                let mut acc = KmerAccumulator::new(config, limits);
                let mut first_err: Option<(u64, Error)> = None;

                loop {
                    let batch = {
                        let guard = rx.lock().expect("seq-kmer work queue poisoned");
                        guard.recv()
                    };
                    let Ok(batch) = batch else {
                        break;
                    };

                    // Batches are enqueued in strictly ascending `first_record` order over a FIFO
                    // channel, so once `first_record >= err_fence`, no remaining batch can contain
                    // an earlier error.
                    if batch.first_record >= err_fence.load(Ordering::Acquire) {
                        let _ = rec_tx.try_send(batch);
                        break;
                    }

                    let mut start = 0usize;
                    let mut hit_err = false;
                    for (offset, &end) in batch.ends.iter().enumerate() {
                        let record_idx = batch.first_record + offset as u64;
                        if record_idx >= err_fence.load(Ordering::Acquire) {
                            hit_err = true;
                            break;
                        }
                        let seq = &batch.data[start..end];
                        start = end;
                        if let Err(err) = acc.push_record_at(seq, record_idx) {
                            err_fence.fetch_min(record_idx, Ordering::AcqRel);
                            first_err = Some((record_idx, err));
                            hit_err = true;
                            break;
                        }
                    }

                    let _ = rec_tx.try_send(batch);
                    if hit_err {
                        break;
                    }
                }

                (acc, first_err)
            }));
        }

        // Drop the calling thread's receiver handle immediately so if all workers
        // exit early on an error fence, `work_tx.send` unblocks with `SendError`.
        drop(work_rx);
        drop(recycle_tx);

        let take_batch = |first_record: u64| -> SeqBatch {
            let mut b = recycle_rx
                .try_recv()
                .unwrap_or_else(|_| SeqBatch::with_capacity(PARALLEL_BATCH_TARGET_BYTES));
            b.reset(first_record);
            b
        };

        let mut reader_err: Option<(u64, Error)> = None;
        let mut next_record: u64 = 0;
        let mut batch = take_batch(0);

        match config.format {
            Format::Fasta => {
                let mut r = FastaReader::with_limits(reader, reader_limits);
                let mut rec = FastaRecord::default();
                loop {
                    if next_record >= earliest_error.load(Ordering::Acquire) {
                        break;
                    }
                    match r.read_record(&mut rec) {
                        Ok(true) => {
                            batch.push(&rec.seq);
                            next_record += 1;
                            if batch.data.len() >= PARALLEL_BATCH_TARGET_BYTES {
                                let filled = std::mem::replace(&mut batch, take_batch(next_record));
                                if work_tx.send(filled).is_err() {
                                    break;
                                }
                            }
                        }
                        Ok(false) => {
                            if !batch.ends.is_empty()
                                && batch.first_record < earliest_error.load(Ordering::Acquire)
                            {
                                let _ = work_tx.send(batch);
                            }
                            break;
                        }
                        Err(seq_err) => {
                            if !batch.ends.is_empty()
                                && batch.first_record < earliest_error.load(Ordering::Acquire)
                            {
                                let _ = work_tx.send(batch);
                            }
                            earliest_error.fetch_min(next_record, Ordering::AcqRel);
                            reader_err = Some((next_record, Error::SeqIo(seq_err)));
                            break;
                        }
                    }
                }
            }
            Format::Fastq => {
                let mut r = FastqReader::with_limits(reader, reader_limits);
                let mut rec = FastqRecord::default();
                loop {
                    if next_record >= earliest_error.load(Ordering::Acquire) {
                        break;
                    }
                    match r.read_record(&mut rec) {
                        Ok(true) => {
                            batch.push(&rec.seq);
                            next_record += 1;
                            if batch.data.len() >= PARALLEL_BATCH_TARGET_BYTES {
                                let filled = std::mem::replace(&mut batch, take_batch(next_record));
                                if work_tx.send(filled).is_err() {
                                    break;
                                }
                            }
                        }
                        Ok(false) => {
                            if !batch.ends.is_empty()
                                && batch.first_record < earliest_error.load(Ordering::Acquire)
                            {
                                let _ = work_tx.send(batch);
                            }
                            break;
                        }
                        Err(seq_err) => {
                            if !batch.ends.is_empty()
                                && batch.first_record < earliest_error.load(Ordering::Acquire)
                            {
                                let _ = work_tx.send(batch);
                            }
                            earliest_error.fetch_min(next_record, Ordering::AcqRel);
                            reader_err = Some((next_record, Error::SeqIo(seq_err)));
                            break;
                        }
                    }
                }
            }
        }

        drop(work_tx);

        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            results.push(handle.join().expect("seq-kmer worker thread panicked"));
        }
        (reader_err, results)
    });

    // Exact single-thread error precedence: globally smallest `record_idx` wins.
    let mut earliest: Option<(u64, Error)> = reader_err;
    for (_, worker_err) in &mut worker_results {
        if let Some((rec_idx, err)) = worker_err.take() {
            match &earliest {
                Some((best_rec, _)) if *best_rec <= rec_idx => {}
                _ => earliest = Some((rec_idx, err)),
            }
        }
    }
    if let Some((_, err)) = earliest {
        return Err(err);
    }

    // Merge into the largest worker map to minimize re-insertions.
    let largest_idx = worker_results
        .iter()
        .enumerate()
        .max_by_key(|(_, (acc, _))| acc.counts.len())
        .map(|(i, _)| i)
        .unwrap_or(0);
    let (mut merged, _) = worker_results.swap_remove(largest_idx);
    for (other, _) in worker_results {
        merged.merge_from(other)?;
    }

    Ok(merged.finish(config.min_count))
}

/// Count exact 2-bit-packed DNA or RNA k-mers (`1 <= k <= 31`) over plain-text
/// FASTA or FASTQ in `O(B + U log U)` time and `O(L_max + U)` space.
pub fn count_kmers<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<KmerCounts, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return count_kmers_parallel(reader, config, limits);
    }

    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut acc = KmerAccumulator::new(config, limits);

    match config.format {
        Format::Fasta => {
            let mut r = FastaReader::with_limits(reader, reader_limits);
            let mut rec = FastaRecord::default();
            while r.read_record(&mut rec)? {
                acc.push_record(&rec.seq)?;
            }
        }
        Format::Fastq => {
            let mut r = FastqReader::with_limits(reader, reader_limits);
            let mut rec = FastqRecord::default();
            while r.read_record(&mut rec)? {
                acc.push_record(&rec.seq)?;
            }
        }
    }

    Ok(acc.finish(config.min_count))
}

fn map_push_error(err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(seq_err) => Error::SeqIo(seq_err),
        PushSeqError::Callback(err) => err,
    }
}

/// Push-based incremental FASTA/FASTQ k-mer counting session (`moonwater-stream-v1`).
///
/// Shares [`KmerAccumulator`], exact 2-bit canonical rolling updates, and numeric
/// radix sorting with [`count_kmers`], producing bit-for-bit identical [`KmerCounts`]
/// across arbitrary push chunk boundaries.
pub struct KmerStream {
    decoder: PushSeqDecoder,
    acc: KmerAccumulator,
    min_count: u64,
}

impl KmerStream {
    /// Validate `config` and construct a new push-streaming k-mer counting session.
    pub fn new(config: &Config, limits: &Limits) -> Result<Self, Error> {
        config.validate()?;
        let format = match config.format {
            Format::Fasta => PushFormat::Fasta,
            Format::Fastq => PushFormat::Fastq,
        };
        let reader_limits = ReaderLimits::new(limits.max_record_bytes);
        Ok(Self {
            decoder: PushSeqDecoder::with_limits(format, reader_limits),
            acc: KmerAccumulator::new(config, limits),
            min_count: config.min_count,
        })
    }

    /// Push the next chunk of plain-text FASTA/FASTQ bytes.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let acc = &mut self.acc;
        self.decoder
            .push(chunk, &mut |rec| acc.push_record(rec.seq()))
            .map_err(map_push_error)
    }

    /// Signal EOF, validate any trailing record, and return exact [`KmerCounts`].
    pub fn finish(mut self) -> Result<KmerCounts, Error> {
        let acc = &mut self.acc;
        self.decoder
            .finish(&mut |rec| acc.push_record(rec.seq()))
            .map_err(map_push_error)?;
        Ok(self.acc.finish(self.min_count))
    }
}

/// Record-level `moonwater.seq-kmer` sink for fused single-pass sequence pipelines
/// (Constitution Article 13).
///
/// Shares 100% of 2-bit canonical rolling k-mer hashing and exact radix sorting
/// with [`count_kmers`] without intermediate FASTA/FASTQ serialization and re-parsing.
pub struct SeqKmerRecordSink {
    acc: KmerAccumulator,
    min_count: u64,
}

impl SeqKmerRecordSink {
    /// Validate `config` and construct a record-level k-mer counting sink.
    pub fn new(config: &Config, limits: &Limits) -> Result<Self, Error> {
        config.validate()?;
        if limits.threads == 0 {
            return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
        }
        Ok(Self {
            acc: KmerAccumulator::new(config, limits),
            min_count: config.min_count,
        })
    }

    /// Observe one decoded sequence slice from a shared fused FASTA/FASTQ reader.
    pub fn observe_seq(&mut self, seq: &[u8]) -> Result<(), Error> {
        self.acc.push_record(seq)
    }

    /// Returns `true` when `ambiguousBasePolicy == "reject"` can fail on non-alphabet bytes.
    pub const fn rejects_ambiguous(&self) -> bool {
        matches!(self.acc.policy, AmbiguousBasePolicy::Reject)
    }

    /// Number of distinct k-mers currently accumulated (useful for largest-first merging).
    pub fn distinct_len(&self) -> usize {
        self.acc.counts.len()
    }

    /// Merge another [`SeqKmerRecordSink`] into `self` associatively (deterministic across thread counts).
    pub fn merge(&mut self, other: Self) -> Result<(), Error> {
        self.acc.merge_from(other.acc)
    }

    /// Finalize exact [`KmerCounts`].
    pub fn finish(self) -> KmerCounts {
        self.acc.finish(self.min_count)
    }
}

/// Parse scientific configuration JSON for `moonwater.seq-kmer`.
///
/// Requires `format`, `alphabet`, `k`, `canonical`, `ambiguousBasePolicy`, and
/// `minCount`. Rejects unknown keys, duplicate keys, nested values, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing format, alphabet, k, canonical, ambiguousBasePolicy, and minCount"
                .to_string(),
        ));
    }

    let mut format: Option<Format> = None;
    let mut alphabet: Option<Alphabet> = None;
    let mut k: Option<usize> = None;
    let mut canonical: Option<bool> = None;
    let mut policy: Option<AmbiguousBasePolicy> = None;
    let mut min_count: Option<u64> = None;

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
                format = Some(match val.as_str() {
                    "fasta" => Format::Fasta,
                    "fastq" => Format::Fastq,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported format `{other}`; expected `fasta` or `fastq`"
                        )));
                    }
                });
            }
            "alphabet" => {
                if alphabet.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `alphabet`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                alphabet = Some(match val.as_str() {
                    "dna" => Alphabet::Dna,
                    "rna" => Alphabet::Rna,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported alphabet `{other}`; expected `dna` or `rna`"
                        )));
                    }
                });
            }
            "k" => {
                if k.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `k`".to_string()));
                }
                let raw = p.parse_u64()?;
                let val = usize::try_from(raw)
                    .map_err(|_| Error::InvalidConfig("k exceeds platform usize".into()))?;
                k = Some(val);
            }
            "canonical" => {
                if canonical.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `canonical`".to_string(),
                    ));
                }
                canonical = Some(p.parse_bool()?);
            }
            "ambiguousBasePolicy" => {
                if policy.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `ambiguousBasePolicy`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                policy = Some(match val.as_str() {
                    "skip" => AmbiguousBasePolicy::Skip,
                    "reject" => AmbiguousBasePolicy::Reject,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported ambiguousBasePolicy `{other}`; expected `skip` or `reject`"
                        )));
                    }
                });
            }
            "minCount" => {
                if min_count.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `minCount`".to_string(),
                    ));
                }
                min_count = Some(p.parse_u64()?);
            }
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config field `{other}`"
                )));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(',') => p.i += 1,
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
            "unexpected trailing content after JSON object".to_string(),
        ));
    }

    let config = Config {
        format: format.ok_or_else(|| Error::InvalidConfig("missing required `format`".into()))?,
        alphabet: alphabet
            .ok_or_else(|| Error::InvalidConfig("missing required `alphabet`".into()))?,
        k: k.ok_or_else(|| Error::InvalidConfig("missing required `k`".into()))?,
        canonical: canonical
            .ok_or_else(|| Error::InvalidConfig("missing required `canonical`".into()))?,
        ambiguous_base_policy: policy
            .ok_or_else(|| Error::InvalidConfig("missing required `ambiguousBasePolicy`".into()))?,
        min_count: min_count
            .ok_or_else(|| Error::InvalidConfig("missing required `minCount`".into()))?,
    };
    config.validate()?;
    Ok(config)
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
                "expected `{expected}` in JSON config"
            ))),
        }
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        let rest = &self.s[self.i..];
        if rest.starts_with("true") {
            self.i += 4;
            Ok(true)
        } else if rest.starts_with("false") {
            self.i += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(
                "expected boolean `true` or `false` in JSON config".to_string(),
            ))
        }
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
                        return Err(Error::InvalidConfig("unterminated escape in JSON".into()));
                    };
                    self.i += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported JSON string escape".into(),
                            ));
                        }
                    }
                }
                c if (c as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".into(),
                    ));
                }
                c => out.push(c),
            }
        }
        Err(Error::InvalidConfig(
            "unterminated JSON string in config".to_string(),
        ))
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        let start = self.i;
        if self.peek() == Some('-') {
            return Err(Error::InvalidConfig(
                "integer config field must be non-negative".to_string(),
            ));
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.i += 1;
            } else {
                break;
            }
        }
        if self.i == start {
            return Err(Error::InvalidConfig(
                "expected non-negative integer in JSON config".to_string(),
            ));
        }
        let digits = &self.s[start..self.i];
        if digits.len() > 1 && digits.starts_with('0') {
            return Err(Error::InvalidConfig(
                "leading zeros are not allowed in JSON integers".to_string(),
            ));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(Error::InvalidConfig(
                "floating-point numbers are not allowed for integer fields".to_string(),
            ));
        }
        digits
            .parse::<u64>()
            .map_err(|_| Error::InvalidConfig("integer config value overflowed u64".to_string()))
    }
}
