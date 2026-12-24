//! Moonwater Microtool: `moonwater.seq-stats`
//! Version: `1.0.0`
//! Contract: `specs/tools/seq-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `sequences` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_seq_stats::{compute_stats, Config, Format, Limits};
//!
//! let fasta: &[u8] = b">chr1\nGGCCNN\n>chr2\nACGT\n";
//! let stats = compute_stats(fasta, &Config::new(Format::Fasta), &Limits::default())?;
//! assert_eq!(stats.record_count, 2);
//! assert_eq!(stats.total_bases, 10);
//! assert_eq!(stats.n50, Some(6));
//! assert_eq!(stats.l50, Some(1));
//! assert_eq!(stats.gc_bases, 6);
//! assert_eq!(stats.called_bases, 8);
//! # Ok::<(), moonwater_seq_stats::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastqReader,
    Format as PushFormat, PushSeqDecoder, PushSeqError, ReaderLimits,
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

/// Scientific configuration for `moonwater.seq-stats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
}

impl Config {
    pub const fn new(format: Format) -> Self {
        Self { format }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new(Format::Fasta)
    }
}

/// Execution limits (Article 4 & 6). These bound memory, concurrency, and
/// arithmetic; they never alter the scientific result of an accepted input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single record by `moonwater-seqio`.
    pub max_record_bytes: usize,
    /// Maximum number of sequence records accepted before returning [`Error::TooManyRecords`].
    pub max_records: usize,
    /// Explicit worker thread count (`>= 1`). Default `1` uses the single-threaded fast path.
    pub threads: usize,
}

impl Limits {
    /// Default record cap (50 million records).
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;
    /// Default explicit worker thread count (single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    pub const fn new(max_record_bytes: usize, max_records: usize) -> Self {
        Self {
            max_record_bytes,
            max_records,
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
            Self::DEFAULT_MAX_RECORDS,
        )
    }
}

/// Exact case-insensitive base composition counts across all sequence bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BaseCounts {
    pub a: u64,
    pub c: u64,
    pub g: u64,
    pub t: u64,
    pub u: u64,
    pub n: u64,
    /// All other printable ASCII sequence bytes (`0x21..=0x7E`), e.g. IUPAC
    /// ambiguity codes (`R`, `Y`, `S`, `W`, `K`, `M`, etc.) or gap symbols.
    pub other: u64,
}

impl BaseCounts {
    /// Collapse a 256-entry byte histogram into exact case-insensitive counts.
    fn from_histogram(hist: &[u64; 256], total_bases: u64) -> Self {
        let a = hist[b'A' as usize] + hist[b'a' as usize];
        let c = hist[b'C' as usize] + hist[b'c' as usize];
        let g = hist[b'G' as usize] + hist[b'g' as usize];
        let t = hist[b'T' as usize] + hist[b't' as usize];
        let u = hist[b'U' as usize] + hist[b'u' as usize];
        let n = hist[b'N' as usize] + hist[b'n' as usize];
        let known = a + c + g + t + u + n;
        Self {
            a,
            c,
            g,
            t,
            u,
            n,
            other: total_bases - known,
        }
    }

    /// Exact sum `g + c`.
    pub const fn gc_bases(&self) -> u64 {
        self.g + self.c
    }

    /// Exact sum `a + c + g + t + u` (called canonical nucleotide bases).
    pub const fn called_bases(&self) -> u64 {
        self.a + self.c + self.g + self.t + self.u
    }
}

/// Exact summary statistics produced by `moonwater.seq-stats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    pub record_count: u64,
    pub empty_record_count: u64,
    pub total_bases: u64,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub n50: Option<u64>,
    pub l50: Option<u64>,
    pub gc_bases: u64,
    pub called_bases: u64,
    pub base_counts: BaseCounts,
}

impl Stats {
    /// Derived mean sequence length (`total_bases / record_count`), or `None`
    /// when `record_count == 0`.
    pub fn mean_length(&self) -> Option<f64> {
        if self.record_count == 0 {
            None
        } else {
            Some(self.total_bases as f64 / self.record_count as f64)
        }
    }

    /// Derived GC fraction over all bases (`gc_bases / total_bases`), matching
    /// `seqkit stats`'s denominator. Returns `None` when `total_bases == 0`.
    pub fn gc_fraction_total(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.gc_bases as f64 / self.total_bases as f64)
        }
    }

    /// Derived GC fraction over called canonical bases (`gc_bases / called_bases`),
    /// excluding `N` and `other`. Returns `None` when `called_bases == 0`.
    pub fn gc_fraction_called(&self) -> Option<f64> {
        if self.called_bases == 0 {
            None
        } else {
            Some(self.gc_bases as f64 / self.called_bases as f64)
        }
    }

    /// Render the exact canonical JSON output (keys sorted lexicographically,
    /// no insignificant whitespace).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256);
        let b = &self.base_counts;
        let _ = write!(
            out,
            "{{\"baseCounts\":{{\"a\":{},\"c\":{},\"g\":{},\"n\":{},\"other\":{},\"t\":{},\"u\":{}}},\"calledBases\":{},\"emptyRecordCount\":{},\"gcBases\":{},\"l50\":{},\"maxLength\":{},\"minLength\":{},\"n50\":{},\"recordCount\":{},\"totalBases\":{}}}",
            b.a,
            b.c,
            b.g,
            b.n,
            b.other,
            b.t,
            b.u,
            self.called_bases,
            self.empty_record_count,
            self.gc_bases,
            opt_u64_json(self.l50),
            opt_u64_json(self.max_length),
            opt_u64_json(self.min_length),
            opt_u64_json(self.n50),
            self.record_count,
            self.total_bases,
        );
        out.into_bytes()
    }
}

fn opt_u64_json(value: Option<u64>) -> String {
    match value {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    }
}

/// Structured error returned by `moonwater.seq-stats`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA/FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Record count exceeded `Limits::max_records`.
    TooManyRecords { limit: usize },
    /// Cumulative base count overflowed `u64`.
    LengthOverflow,
}

impl Error {
    /// Returns `true` when the error was caused by an execution resource or
    /// arithmetic limit rather than malformed scientific input.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::TooManyRecords { .. } | Error::LengthOverflow | Error::SeqIo(_)
        ) && match self {
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            _ => true,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::TooManyRecords { limit } => {
                write!(f, "record count exceeds execution limit ({limit})")
            }
            Error::LengthOverflow => write!(f, "total base count overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            _ => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

/// Exclusive upper bound for dense length histogram buckets (`0..65_536`, `<= 512 KiB`).
const DENSE_LENGTH_LIMIT: usize = 65_536;

/// Grow `dense` on demand up to `DENSE_LENGTH_LIMIT` without over-allocating past
/// `512 KiB` (`65_536 * 8` bytes).
fn grow_dense(dense: &mut Vec<u64>, needed_len: usize) {
    debug_assert!(needed_len <= DENSE_LENGTH_LIMIT);
    if needed_len > dense.len() {
        if needed_len > dense.capacity() {
            let next_cap = dense
                .capacity()
                .saturating_mul(2)
                .max(needed_len)
                .min(DENSE_LENGTH_LIMIT);
            dense.reserve_exact(next_cap - dense.len());
        }
        dense.resize(needed_len, 0);
    }
}

struct Accumulator {
    record_count: u64,
    empty_record_count: u64,
    total_bases: u64,
    min_length: Option<u64>,
    max_length: Option<u64>,
    /// 4-way striped byte histogram to avoid store-to-load forwarding stalls on repeated bases.
    hist: [[u64; 256]; 4],
    /// Exact counts for sequence lengths `0..DENSE_LENGTH_LIMIT` (grows on demand, `<= 512 KiB`).
    dense: Vec<u64>,
    /// Exact counts for sequence lengths `>= DENSE_LENGTH_LIMIT`.
    tail: BTreeMap<u64, u64>,
    max_records: usize,
}

impl Accumulator {
    fn new(max_records: usize) -> Self {
        Self {
            record_count: 0,
            empty_record_count: 0,
            total_bases: 0,
            min_length: None,
            max_length: None,
            hist: [[0u64; 256]; 4],
            dense: Vec::new(),
            tail: BTreeMap::new(),
            max_records,
        }
    }

    fn record_length(&mut self, len: u64) {
        if len < DENSE_LENGTH_LIMIT as u64 {
            let idx = len as usize;
            grow_dense(&mut self.dense, idx + 1);
            self.dense[idx] += 1;
        } else {
            *self.tail.entry(len).or_insert(0) += 1;
        }
    }

    fn push(&mut self, seq: &[u8]) -> Result<(), Error> {
        if self.record_count >= self.max_records as u64 {
            return Err(Error::TooManyRecords {
                limit: self.max_records,
            });
        }
        let len = seq.len() as u64;
        self.total_bases = self
            .total_bases
            .checked_add(len)
            .ok_or(Error::LengthOverflow)?;
        self.record_count += 1;
        if len == 0 {
            self.empty_record_count += 1;
        }
        self.min_length = Some(self.min_length.map_or(len, |m| m.min(len)));
        self.max_length = Some(self.max_length.map_or(len, |m| m.max(len)));
        let (chunks, rem) = seq.as_chunks::<4>();
        for &[b0, b1, b2, b3] in chunks {
            self.hist[0][b0 as usize] += 1;
            self.hist[1][b1 as usize] += 1;
            self.hist[2][b2 as usize] += 1;
            self.hist[3][b3 as usize] += 1;
        }
        for &byte in rem {
            self.hist[0][byte as usize] += 1;
        }
        self.record_length(len);
        Ok(())
    }

    fn collapsed_histogram(&self) -> [u64; 256] {
        let mut out = self.hist[0];
        for lane in &self.hist[1..] {
            for (dst, &src) in out.iter_mut().zip(lane.iter()) {
                *dst += src;
            }
        }
        out
    }

    fn merge_from(&mut self, other: Accumulator) -> Result<(), Error> {
        let new_record_count = self
            .record_count
            .checked_add(other.record_count)
            .ok_or(Error::LengthOverflow)?;
        if new_record_count > self.max_records as u64 {
            return Err(Error::TooManyRecords {
                limit: self.max_records,
            });
        }
        self.record_count = new_record_count;
        self.empty_record_count = self
            .empty_record_count
            .checked_add(other.empty_record_count)
            .ok_or(Error::LengthOverflow)?;
        self.total_bases = self
            .total_bases
            .checked_add(other.total_bases)
            .ok_or(Error::LengthOverflow)?;
        self.min_length = match (self.min_length, other.min_length) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.max_length = match (self.max_length, other.max_length) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let other_hist = other.collapsed_histogram();
        for (dst, &src) in self.hist[0].iter_mut().zip(other_hist.iter()) {
            *dst = dst.checked_add(src).ok_or(Error::LengthOverflow)?;
        }
        if other.dense.len() > self.dense.len() {
            grow_dense(&mut self.dense, other.dense.len());
        }
        for (dst, &src) in self.dense.iter_mut().zip(other.dense.iter()) {
            if src != 0 {
                *dst = dst.checked_add(src).ok_or(Error::LengthOverflow)?;
            }
        }
        for (len, count) in other.tail {
            if count != 0 {
                let entry = self.tail.entry(len).or_insert(0);
                *entry = entry.checked_add(count).ok_or(Error::LengthOverflow)?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Stats {
        let (n50, l50) = compute_n50_l50(&self.dense, &self.tail, self.total_bases);
        let hist = self.collapsed_histogram();
        let base_counts = BaseCounts::from_histogram(&hist, self.total_bases);
        let gc_bases = base_counts.gc_bases();
        let called_bases = base_counts.called_bases();
        Stats {
            record_count: self.record_count,
            empty_record_count: self.empty_record_count,
            total_bases: self.total_bases,
            min_length: self.min_length,
            max_length: self.max_length,
            n50,
            l50,
            gc_bases,
            called_bases,
            base_counts,
        }
    }
}

/// Exact integer N50 and L50 from the hybrid length histogram: scan `tail` (`>= DENSE_LENGTH_LIMIT`)
/// then `dense` (`0..DENSE_LENGTH_LIMIT`) in strictly descending length order and pick the smallest
/// prefix covering at least half of `total_bases` (`cum >= ceil(total_bases / 2)`).
fn compute_n50_l50(
    dense: &[u64],
    tail: &BTreeMap<u64, u64>,
    total_bases: u64,
) -> (Option<u64>, Option<u64>) {
    if total_bases == 0 {
        return (None, None);
    }
    let half = u128::from(total_bases).div_ceil(2);
    let mut cum: u128 = 0;
    let mut l50_count: u64 = 0;

    let buckets = tail.iter().rev().map(|(&len, &count)| (len, count)).chain(
        dense
            .iter()
            .enumerate()
            .rev()
            .map(|(idx, &count)| (idx as u64, count)),
    );

    for (len, count) in buckets {
        if count == 0 || len == 0 {
            continue;
        }
        let group_bases = u128::from(len) * u128::from(count);
        if cum + group_bases >= half {
            let need = half - cum;
            let take = need.div_ceil(u128::from(len));
            return (Some(len), Some(l50_count + take as u64));
        }
        cum += group_bases;
        l50_count += count;
    }

    unreachable!("sum of histogram lengths equals total_bases > 0")
}

/// Target sequence bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_MAX_RECORDS: usize = 16_384;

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

    fn is_full(&self) -> bool {
        self.data.len() >= PARALLEL_BATCH_TARGET_BYTES
            || self.ends.len() >= PARALLEL_BATCH_MAX_RECORDS
    }
}

/// Deterministic chunk-parallel FASTQ statistics reducer (`Limits::threads > 1`).
///
/// The calling thread splits raw 4-line FASTQ chunks via [`FastqReader::read_raw_chunk`]
/// without validating or copying per-record fields, while workers parse, validate,
/// and tally histograms in parallel via [`FastqReader::with_offsets`] and zero-copy
/// [`FastqReader::try_for_each_record`]. Exact single-threaded error precedence
/// (lowest 0-based `record_idx` wins, with `SeqIo` parse/validation checked before
/// `TooManyRecords` on the same record) is preserved via an `AtomicU64` error fence.
#[cfg(not(target_arch = "wasm32"))]
fn compute_stats_fastq_parallel<R: BufRead>(reader: R, limits: &Limits) -> Result<Stats, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    enum WorkerStop {
        Fence,
        SeqIo(SeqIoError),
        Tool(Error),
    }

    impl From<SeqIoError> for WorkerStop {
        fn from(err: SeqIoError) -> Self {
            WorkerStop::SeqIo(err)
        }
    }

    struct RawChunk {
        initial_line: u64,
        first_rec_idx: u64,
        bytes: Vec<u8>,
    }

    let threads = limits.threads;
    let channel_cap = threads.saturating_mul(2).max(2);
    let (work_tx, work_rx) = mpsc::sync_channel::<RawChunk>(channel_cap);
    let work_rx = Arc::new(Mutex::new(work_rx));
    let (recycle_tx, recycle_rx) =
        mpsc::sync_channel::<Vec<u8>>(channel_cap.saturating_add(threads));
    let earliest_error = Arc::new(AtomicU64::new(u64::MAX));
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let max_records = limits.max_records as u64;
    let max_records_usize = limits.max_records;

    let (reader_err, mut worker_results) = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error);
            handles.push(scope.spawn(move || {
                let mut acc = Accumulator::new(usize::MAX);
                let mut first_err: Option<(u64, Error)> = None;

                loop {
                    let chunk = {
                        let guard = rx.lock().expect("seq-stats work queue poisoned");
                        guard.recv()
                    };
                    let Ok(chunk) = chunk else {
                        break;
                    };

                    if chunk.first_rec_idx >= err_fence.load(Ordering::Acquire) {
                        let _ = rec_tx.try_send(chunk.bytes);
                        break;
                    }

                    let mut cr = FastqReader::with_offsets(
                        &chunk.bytes[..],
                        reader_limits,
                        chunk.initial_line,
                        chunk.first_rec_idx,
                    );
                    let mut rec_idx = chunk.first_rec_idx;
                    let mut hit_err = false;
                    let res = cr.try_for_each_record(|rec| {
                        let idx = rec_idx;
                        if idx >= err_fence.load(Ordering::Acquire) {
                            return Err(WorkerStop::Fence);
                        }
                        if idx >= max_records {
                            return Err(WorkerStop::Tool(Error::TooManyRecords {
                                limit: max_records_usize,
                            }));
                        }
                        rec_idx += 1;
                        acc.push(rec.seq).map_err(WorkerStop::Tool)
                    });
                    if let Err(stop) = res {
                        hit_err = true;
                        match stop {
                            WorkerStop::Fence => {}
                            WorkerStop::SeqIo(seq_err) => {
                                let err_idx = rec_idx;
                                err_fence.fetch_min(err_idx, Ordering::AcqRel);
                                first_err = Some((err_idx, Error::SeqIo(seq_err)));
                            }
                            WorkerStop::Tool(err) => {
                                // `rec_idx` was incremented before `acc.push`, or not incremented
                                // for `TooManyRecords` — recover exact 0-based failing index.
                                let err_idx = match &err {
                                    Error::TooManyRecords { .. } => rec_idx,
                                    _ => rec_idx.saturating_sub(1),
                                };
                                err_fence.fetch_min(err_idx, Ordering::AcqRel);
                                first_err = Some((err_idx, err));
                            }
                        }
                    }

                    let _ = rec_tx.try_send(chunk.bytes);
                    if hit_err {
                        break;
                    }
                }

                (acc, first_err)
            }));
        }

        drop(work_rx);
        drop(recycle_tx);

        let mut reader_err: Option<(u64, Error)> = None;
        let mut r = FastqReader::with_limits(reader, reader_limits);
        loop {
            let cur_rec = r.records_read();
            if cur_rec >= earliest_error.load(Ordering::Acquire) {
                break;
            }
            // Allow dispatching the chunk containing `max_records` so a SeqIo parse error
            // on record `max_records` takes precedence over `TooManyRecords`, matching 1T.
            if cur_rec > max_records {
                break;
            }
            let mut bytes = recycle_rx
                .try_recv()
                .unwrap_or_else(|_| Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES));
            match r.read_raw_chunk(PARALLEL_BATCH_TARGET_BYTES, &mut bytes) {
                Ok(Some((initial_line, first_rec_idx, _))) => {
                    if work_tx
                        .send(RawChunk {
                            initial_line,
                            first_rec_idx,
                            bytes,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(None) => break,
                Err(seq_err) => {
                    if seq_err.kind() == SeqIoErrorKind::AfterError {
                        break;
                    }
                    let err_rec = r.records_read();
                    earliest_error.fetch_min(err_rec, Ordering::AcqRel);
                    reader_err = Some((err_rec, Error::SeqIo(seq_err)));
                    break;
                }
            }
        }

        drop(work_tx);

        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            results.push(handle.join().expect("seq-stats worker thread panicked"));
        }
        (reader_err, results)
    });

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

    let largest_idx = worker_results
        .iter()
        .enumerate()
        .max_by_key(|(_, (acc, _))| (acc.tail.len(), acc.dense.len()))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let (mut merged, _) = worker_results.swap_remove(largest_idx);
    for (other, _) in worker_results {
        merged.merge_from(other)?;
    }

    Ok(merged.finish())
}

/// Deterministic parallel sequence-stats reducer (`Limits::threads > 1`, ADR-0006 Pattern 1).
///
/// For FASTQ, dispatches raw 4-line chunks so parsing, ASCII validation, and base
/// histograms all run in parallel. For FASTA, parses records sequentially and
/// dispatches recycled sequence batches over a bounded `sync_channel(2 * threads)`.
#[cfg(not(target_arch = "wasm32"))]
fn compute_stats_parallel<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<Stats, Error> {
    if config.format == Format::Fastq {
        return compute_stats_fastq_parallel(reader, limits);
    }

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
                // `max_records` is enforced strictly in input order by the coordinator.
                let mut acc = Accumulator::new(usize::MAX);
                let mut first_err: Option<(u64, Error)> = None;

                loop {
                    let batch = {
                        let guard = rx.lock().expect("seq-stats work queue poisoned");
                        guard.recv()
                    };
                    let Ok(batch) = batch else {
                        break;
                    };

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
                        if let Err(err) = acc.push(seq) {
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

        // Drop coordinator's worker-side handles immediately so early exit unblocks `send`.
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
        let max_records = limits.max_records as u64;
        let mut batch = take_batch(0);

        let mut r = FastaReader::with_limits(reader, reader_limits);
        let mut rec = FastaRecord::default();
        loop {
            if next_record >= earliest_error.load(Ordering::Acquire) {
                break;
            }
            match r.read_record(&mut rec) {
                Ok(true) => {
                    if next_record >= max_records {
                        if !batch.ends.is_empty()
                            && batch.first_record < earliest_error.load(Ordering::Acquire)
                        {
                            let _ = work_tx.send(batch);
                        }
                        earliest_error.fetch_min(next_record, Ordering::AcqRel);
                        reader_err = Some((
                            next_record,
                            Error::TooManyRecords {
                                limit: limits.max_records,
                            },
                        ));
                        break;
                    }
                    batch.push(&rec.seq);
                    next_record += 1;
                    if batch.is_full() {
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

        drop(work_tx);

        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            results.push(handle.join().expect("seq-stats worker thread panicked"));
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

    let largest_idx = worker_results
        .iter()
        .enumerate()
        .max_by_key(|(_, (acc, _))| (acc.tail.len(), acc.dense.len()))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let (mut merged, _) = worker_results.swap_remove(largest_idx);
    for (other, _) in worker_results {
        merged.merge_from(other)?;
    }

    Ok(merged.finish())
}

/// Compute exact summary statistics over a buffered plain-text FASTA or FASTQ stream.
pub fn compute_stats<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<Stats, Error> {
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return compute_stats_parallel(reader, config, limits);
    }

    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut acc = Accumulator::new(limits.max_records);

    match config.format {
        Format::Fasta => {
            let mut r = FastaReader::with_limits(reader, reader_limits);
            let mut rec = FastaRecord::default();
            while r.read_record(&mut rec)? {
                acc.push(&rec.seq)?;
            }
        }
        Format::Fastq => {
            let mut r = FastqReader::with_limits(reader, reader_limits);
            r.try_for_each_record(|rec| acc.push(rec.seq))?;
        }
    }

    Ok(acc.finish())
}

fn map_push_error(err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(seq_err) => Error::SeqIo(seq_err),
        PushSeqError::Callback(err) => err,
    }
}

/// Push-based incremental FASTA/FASTQ statistics session (`moonwater-stream-v1`).
///
/// Shares [`Accumulator`] and exact N50/L50 logic with [`compute_stats`], producing
/// bit-for-bit identical [`Stats`] across arbitrary push chunk boundaries.
pub struct StatsStream {
    decoder: PushSeqDecoder,
    acc: Accumulator,
}

impl StatsStream {
    /// Construct a new push-streaming statistics session with explicit config and limits.
    pub fn new(config: &Config, limits: &Limits) -> Self {
        let format = match config.format {
            Format::Fasta => PushFormat::Fasta,
            Format::Fastq => PushFormat::Fastq,
        };
        let reader_limits = ReaderLimits::new(limits.max_record_bytes);
        Self {
            decoder: PushSeqDecoder::with_limits(format, reader_limits),
            acc: Accumulator::new(limits.max_records),
        }
    }

    /// Push the next chunk of plain-text FASTA/FASTQ bytes.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let acc = &mut self.acc;
        self.decoder
            .push(chunk, &mut |rec| acc.push(rec.seq()))
            .map_err(map_push_error)
    }

    /// Signal EOF, validate any trailing record, and return exact [`Stats`].
    pub fn finish(mut self) -> Result<Stats, Error> {
        let acc = &mut self.acc;
        self.decoder
            .finish(&mut |rec| acc.push(rec.seq()))
            .map_err(map_push_error)?;
        Ok(self.acc.finish())
    }
}

/// Record-level `moonwater.seq-stats` sink for fused single-pass sequence pipelines
/// (Constitution Article 13).
///
/// Shares 100% of base counting and exact N50/L50 logic with [`compute_stats`]
/// without requiring intermediate FASTA/FASTQ serialization and re-parsing.
pub struct SeqStatsRecordSink {
    acc: Accumulator,
}

impl SeqStatsRecordSink {
    /// Construct a record-level sequence statistics sink with explicit execution limits.
    pub fn new(limits: &Limits) -> Self {
        Self {
            acc: Accumulator::new(limits.max_records),
        }
    }

    /// Observe one decoded sequence slice from a shared fused FASTA/FASTQ reader.
    pub fn observe_seq(&mut self, seq: &[u8]) -> Result<(), Error> {
        self.acc.push(seq)
    }

    /// Merge another [`SeqStatsRecordSink`] into `self` associatively (deterministic across thread counts).
    pub fn merge(&mut self, other: Self) -> Result<(), Error> {
        self.acc.merge_from(other.acc)
    }

    /// Finalize exact [`Stats`].
    pub fn finish(self) -> Stats {
        self.acc.finish()
    }
}

/// Parse scientific configuration JSON (`{"format":"fasta"}` or `{"format":"fastq"}`).
///
/// Rejects unknown keys, missing `format`, duplicate keys, nested values,
/// non-UTF-8 bytes, and trailing data.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "missing required field `format`".to_string(),
        ));
    }

    let mut format: Option<Format> = None;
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
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config field `{other}`"
                )));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(',') => {
                p.bump();
            }
            Some('}') => {
                p.bump();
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
            "unexpected trailing data after config object".to_string(),
        ));
    }

    Ok(Config {
        format: format
            .ok_or_else(|| Error::InvalidConfig("missing required field `format`".to_string()))?,
    })
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl JsonParser<'_> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.i += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.bump();
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.bump() {
            Some(ch) if ch == expected => Ok(()),
            _ => Err(Error::InvalidConfig(format!("expected `{expected}`"))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        if matches!(self.peek(), Some('{' | '[')) {
            return Err(Error::InvalidConfig(
                "nested config values are not supported".to_string(),
            ));
        }
        if self.bump() != Some('"') {
            return Err(Error::InvalidConfig("expected a JSON string".to_string()));
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => {
                    let esc = self.bump().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape sequence".to_string())
                    })?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(format!(
                                "unsupported string escape `\\{esc}`"
                            )));
                        }
                    }
                }
                Some(ch) if (ch as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                Some(ch) => out.push(ch),
                None => {
                    return Err(Error::InvalidConfig("unterminated JSON string".to_string()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// Independent naive reference: sort every record length descending and find the
    /// smallest prefix covering at least half of `total_bases` (`2 * cum >= total_bases`).
    fn naive_n50_l50(lengths: &[u64]) -> (Option<u64>, Option<u64>) {
        let total_bases: u64 = lengths.iter().copied().sum();
        if total_bases == 0 {
            return (None, None);
        }
        let mut sorted = lengths.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        let total = u128::from(total_bases);
        let mut cum: u128 = 0;
        for (idx, &len) in sorted.iter().enumerate() {
            cum += u128::from(len);
            if cum * 2 >= total {
                return (Some(len), Some((idx as u64) + 1));
            }
        }
        unreachable!("sum of lengths equals total_bases > 0")
    }

    fn build_histogram_acc(lengths: &[u64]) -> Accumulator {
        let mut acc = Accumulator::new(usize::MAX);
        for &len in lengths {
            acc.record_count += 1;
            if len == 0 {
                acc.empty_record_count += 1;
            }
            acc.total_bases += len;
            acc.min_length = Some(acc.min_length.map_or(len, |m| m.min(len)));
            acc.max_length = Some(acc.max_length.map_or(len, |m| m.max(len)));
            acc.record_length(len);
        }
        acc
    }

    struct XorShift64(u64);

    impl XorShift64 {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    #[test]
    fn hybrid_histogram_matches_naive_sort_reference() {
        let mut long_plus_ones = Vec::with_capacity(65_538);
        long_plus_ones.push(65_536);
        long_plus_ones.resize(65_538, 1);

        let deterministic_cases: Vec<Vec<u64>> = vec![
            vec![],
            vec![0],
            vec![0, 0, 0],
            vec![1],
            vec![150],
            vec![65_535],
            vec![65_536],
            vec![65_537],
            vec![5, 5],
            vec![4, 4, 2],
            vec![6, 4],
            vec![5, 3, 1],
            vec![4, 3, 2],
            vec![65_535, 65_535],
            vec![65_536, 65_536],
            vec![65_536, 65_535],
            vec![65_536, 65_535, 65_535],
            vec![65_537, 65_536, 65_535],
            vec![65_537, 65_535, 2],
            vec![0, 150, 150, 0, 65_535, 65_536, 65_537, 100_000, 100_000, 1],
            vec![u64::MAX / 4, u64::MAX / 4, u64::MAX / 4],
            long_plus_ones,
        ];

        for case in &deterministic_cases {
            let acc = build_histogram_acc(case);
            assert!(acc.dense.len() <= DENSE_LENGTH_LIMIT);
            assert!(acc.dense.capacity() <= DENSE_LENGTH_LIMIT);
            let actual = compute_n50_l50(&acc.dense, &acc.tail, acc.total_bases);
            let expected = naive_n50_l50(case);
            assert_eq!(
                actual,
                expected,
                "mismatch on deterministic case len={}",
                case.len()
            );
        }

        // Seeded randomized trials covering short, boundary (65_530..=65_542), and long reads,
        // plus commutative monoid merge checks.
        let mut rng = XorShift64(0x9e37_79b9_7f4a_7c15);
        for trial in 0..500usize {
            let n = rng.below(120) as usize;
            let mut lengths = Vec::with_capacity(n);
            for _ in 0..n {
                let len = match trial % 4 {
                    // Pure short reads (dense only)
                    0 => rng.below(300),
                    // Boundary-concentrated reads around DENSE_LENGTH_LIMIT
                    1 => 65_530 + rng.below(13),
                    // Mixed short + boundary + long with zeros and duplicates
                    2 => match rng.below(5) {
                        0 => 0,
                        1 => rng.below(500),
                        2 => 65_534 + rng.below(5),
                        3 => 65_536 + rng.below(200_000),
                        _ => [150, 65_535, 65_536, 65_537, 100_000][rng.below(5) as usize],
                    },
                    // Sparse long reads (tail only)
                    _ => 65_536 + rng.below(1_000_000),
                };
                lengths.push(len);
            }

            let acc = build_histogram_acc(&lengths);
            assert!(acc.dense.len() <= DENSE_LENGTH_LIMIT);
            assert!(acc.dense.capacity() <= DENSE_LENGTH_LIMIT);
            let actual = compute_n50_l50(&acc.dense, &acc.tail, acc.total_bases);
            let expected = naive_n50_l50(&lengths);
            assert_eq!(actual, expected, "trial {trial} mismatch");

            // Verify exact commutative monoid merge across 3 splits (forward and reverse).
            let mid1 = lengths.len() / 3;
            let mid2 = (lengths.len() * 2) / 3;
            let mut fwd = build_histogram_acc(&lengths[..mid1]);
            fwd.merge_from(build_histogram_acc(&lengths[mid1..mid2]))
                .unwrap();
            fwd.merge_from(build_histogram_acc(&lengths[mid2..]))
                .unwrap();

            let mut rev = build_histogram_acc(&lengths[mid2..]);
            rev.merge_from(build_histogram_acc(&lengths[mid1..mid2]))
                .unwrap();
            rev.merge_from(build_histogram_acc(&lengths[..mid1]))
                .unwrap();

            assert!(fwd.dense.capacity() <= DENSE_LENGTH_LIMIT);
            assert!(rev.dense.capacity() <= DENSE_LENGTH_LIMIT);
            assert_eq!(fwd.dense, acc.dense);
            assert_eq!(fwd.tail, acc.tail);
            assert_eq!(rev.dense, acc.dense);
            assert_eq!(rev.tail, acc.tail);
            assert_eq!(
                compute_n50_l50(&fwd.dense, &fwd.tail, fwd.total_bases),
                expected
            );
            assert_eq!(
                compute_n50_l50(&rev.dense, &rev.tail, rev.total_bases),
                expected
            );
        }
    }

    #[test]
    fn parallel_threads_match_across_dense_tail_boundary() {
        let mut lengths: Vec<u64> = Vec::new();
        for cycle in 0..4u64 {
            lengths.extend_from_slice(&[
                0,
                1,
                150,
                150,
                1_000,
                65_535,
                65_535,
                65_536,
                65_536,
                65_537,
                131_072 + cycle,
            ]);
            for k in 0..64u64 {
                lengths.push(80 + ((cycle * 64 + k) % 180));
            }
        }
        let (expected_n50, expected_l50) = naive_n50_l50(&lengths);

        let alphabet = b"ACGTacgtNnUuR";
        for format in [Format::Fasta, Format::Fastq] {
            let mut input = Vec::new();
            for (idx, &len) in lengths.iter().enumerate() {
                let fill = alphabet[idx % alphabet.len()];
                match format {
                    Format::Fasta => {
                        let _ = writeln!(&mut input, ">s{idx}");
                        if len > 0 {
                            input.extend(std::iter::repeat_n(fill, len as usize));
                            input.push(b'\n');
                        }
                    }
                    Format::Fastq => {
                        let _ = writeln!(&mut input, "@r{idx}");
                        input.extend(std::iter::repeat_n(fill, len as usize));
                        input.extend_from_slice(b"\n+\n");
                        input.extend(std::iter::repeat_n(b'I', len as usize));
                        input.push(b'\n');
                    }
                }
            }

            let cfg = Config::new(format);
            let s1 = compute_stats(&input[..], &cfg, &Limits::default().with_threads(1)).unwrap();
            let s4 = compute_stats(&input[..], &cfg, &Limits::default().with_threads(4)).unwrap();
            assert_eq!(s1, s4);
            assert_eq!(s1.to_canonical_json(), s4.to_canonical_json());
            assert_eq!(s1.record_count, lengths.len() as u64);
            assert_eq!((s1.n50, s1.l50), (expected_n50, expected_l50));
        }
    }

    #[test]
    fn high_record_count_stream_bounded_dense_histogram() {
        // Stream 1,000,000 short records through StatsStream using reusable chunks:
        //   500,000 x  10 bp =  5,000,000
        //   300,000 x  20 bp =  6,000,000
        //   199,990 x  30 bp =  5,999,700
        //        10 x 199 bp =      1,990
        //   total_bases = 17,001,690, half = 8,500,845
        //   after 199 (10) + 30 (199,990): cum = 6,001,690, count = 200,000
        //   need = 2,499,155 -> ceil(2,499,155 / 20) = 124,958
        //   => N50 = 20, L50 = 324,958
        let cfg = Config::new(Format::Fasta);
        let mut stream = StatsStream::new(&cfg, &Limits::default());

        let make_chunk = |len: usize, reps: usize| -> Vec<u8> {
            let mut buf = Vec::with_capacity(reps * (len + 4));
            for _ in 0..reps {
                buf.extend_from_slice(b">r\n");
                buf.extend(std::iter::repeat_n(b'A', len));
                buf.push(b'\n');
            }
            buf
        };

        let chunk_10 = make_chunk(10, 1_000);
        for _ in 0..500 {
            stream.push(&chunk_10).unwrap();
        }
        let chunk_20 = make_chunk(20, 1_000);
        for _ in 0..300 {
            stream.push(&chunk_20).unwrap();
        }
        let chunk_30 = make_chunk(30, 1_000);
        for _ in 0..199 {
            stream.push(&chunk_30).unwrap();
        }
        stream.push(&make_chunk(30, 990)).unwrap();
        stream.push(&make_chunk(199, 10)).unwrap();

        assert!(
            stream.acc.dense.len() <= 200,
            "dense len {} exceeded 200",
            stream.acc.dense.len()
        );
        assert!(
            stream.acc.dense.capacity() <= 512,
            "dense capacity {} grew unexpectedly",
            stream.acc.dense.capacity()
        );
        assert!(stream.acc.tail.is_empty());

        let stats = stream.finish().unwrap();
        assert_eq!(stats.record_count, 1_000_000);
        assert_eq!(stats.empty_record_count, 0);
        assert_eq!(stats.total_bases, 17_001_690);
        assert_eq!(stats.min_length, Some(10));
        assert_eq!(stats.max_length, Some(199));
        assert_eq!(stats.n50, Some(20));
        assert_eq!(stats.l50, Some(324_958));
        assert_eq!(stats.base_counts.a, 17_001_690);
    }

    #[test]
    fn max_records_enforced_on_push_stream_and_merge() {
        let mut acc = Accumulator::new(2);
        acc.push(b"ACGT").unwrap();
        acc.push(b"GG").unwrap();
        assert!(matches!(
            acc.push(b"A"),
            Err(Error::TooManyRecords { limit: 2 })
        ));

        let mut acc0 = Accumulator::new(0);
        assert!(matches!(
            acc0.push(b""),
            Err(Error::TooManyRecords { limit: 0 })
        ));

        let mut left = Accumulator::new(2);
        left.push(b"AC").unwrap();
        let mut right = Accumulator::new(2);
        right.push(b"GT").unwrap();
        right.push(b"AA").unwrap();
        assert!(matches!(
            left.merge_from(right),
            Err(Error::TooManyRecords { limit: 2 })
        ));

        let mut stream = StatsStream::new(&Config::new(Format::Fasta), &Limits::new(1024, 2));
        // Trailing FASTA record `>c` is flushed at `finish()`.
        stream.push(b">a\nAC\n>b\nGT\n>c\nAA\n").unwrap();
        assert!(matches!(
            stream.finish(),
            Err(Error::TooManyRecords { limit: 2 })
        ));

        let mut stream2 = StatsStream::new(&Config::new(Format::Fasta), &Limits::new(1024, 2));
        assert!(matches!(
            stream2.push(b">a\nAC\n>b\nGT\n>c\nAA\n>d\nTT\n"),
            Err(Error::TooManyRecords { limit: 2 })
        ));
    }
}
