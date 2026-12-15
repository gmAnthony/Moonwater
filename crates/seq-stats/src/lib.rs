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

use std::fmt::{self, Write as _};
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
    /// Maximum number of sequence lengths stored for exact N50/L50 computation.
    pub max_records: usize,
    /// Explicit worker thread count (`>= 1`). Default `1` uses the single-threaded fast path.
    pub threads: usize,
}

impl Limits {
    /// Default record cap (50 million records ≈ 400 MiB for `Vec<u64>`).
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

struct Accumulator {
    record_count: u64,
    empty_record_count: u64,
    total_bases: u64,
    min_length: Option<u64>,
    max_length: Option<u64>,
    hist: [u64; 256],
    lengths: Vec<u64>,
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
            hist: [0u64; 256],
            lengths: Vec::new(),
            max_records,
        }
    }

    fn push(&mut self, seq: &[u8]) -> Result<(), Error> {
        if self.lengths.len() >= self.max_records {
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
        for &byte in seq {
            self.hist[byte as usize] += 1;
        }
        self.lengths.push(len);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn merge_from(&mut self, other: Accumulator) -> Result<(), Error> {
        self.record_count = self
            .record_count
            .checked_add(other.record_count)
            .ok_or(Error::LengthOverflow)?;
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
        for (dst, &src) in self.hist.iter_mut().zip(other.hist.iter()) {
            *dst = dst.checked_add(src).ok_or(Error::LengthOverflow)?;
        }
        self.lengths.extend_from_slice(&other.lengths);
        Ok(())
    }

    fn finish(mut self) -> Stats {
        let (n50, l50) = compute_n50_l50(&mut self.lengths, self.total_bases);
        let base_counts = BaseCounts::from_histogram(&self.hist, self.total_bases);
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

/// Exact integer N50 and L50: sort lengths descending and pick the smallest
/// prefix covering at least half of `total_bases` (`2 * cum >= total_bases`).
fn compute_n50_l50(lengths: &mut [u64], total_bases: u64) -> (Option<u64>, Option<u64>) {
    if total_bases == 0 {
        return (None, None);
    }
    lengths.sort_unstable_by(|a, b| b.cmp(a));
    let total = u128::from(total_bases);
    let mut cum: u128 = 0;
    for (idx, &len) in lengths.iter().enumerate() {
        cum += u128::from(len);
        if cum * 2 >= total {
            return (Some(len), Some((idx as u64) + 1));
        }
    }
    unreachable!("sum of lengths equals total_bases > 0")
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

/// Deterministic parallel sequence-stats reducer (`Limits::threads > 1`, ADR-0006 Pattern 1).
///
/// The calling thread parses FASTA/FASTQ records sequentially (no `Send` bound on `R`),
/// enforces `Limits::max_records` in exact input order, and dispatches flat recycled
/// batches over a bounded `sync_channel(2 * threads)`. Workers tally local base
/// histograms and length vectors without contention and merge deterministically at EOF.
#[cfg(not(target_arch = "wasm32"))]
fn compute_stats_parallel<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<Stats, Error> {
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
        .max_by_key(|(_, (acc, _))| acc.lengths.len())
        .map(|(i, _)| i)
        .unwrap_or(0);
    let (mut merged, _) = worker_results.swap_remove(largest_idx);
    let total_len: usize = merged.lengths.len()
        + worker_results
            .iter()
            .map(|(acc, _)| acc.lengths.len())
            .sum::<usize>();
    if total_len > merged.lengths.capacity() {
        merged.lengths.reserve(total_len - merged.lengths.len());
    }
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
            let mut rec = FastqRecord::default();
            while r.read_record(&mut rec)? {
                acc.push(&rec.seq)?;
            }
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
