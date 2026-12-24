//! Moonwater Microtool: `moonwater.seq-filter`
//! Version: `1.0.0`
//! Contract: `specs/tools/seq-filter-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `sequences` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_seq_filter::{filter_sequences, Config, Format, Limits};
//!
//! let fasta: &[u8] = b">short\nACG\n>gapped\nGGCCNNNNNN\n>clean\nACGTACGT\n";
//! let config = Config {
//!     format: Format::Fasta,
//!     min_length: 5,
//!     max_length: Config::MAX_BOUND,
//!     max_n_bases: 2,
//!     line_width: 0,
//! };
//! let mut out = Vec::new();
//! let report = filter_sequences(fasta, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_read, 3);
//! assert_eq!(report.records_kept, 1);
//! assert_eq!(out, b">clean\nACGTACGT\n");
//! # Ok::<(), moonwater_seq_filter::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{BufRead, Write};
use std::num::NonZeroUsize;

#[cfg(not(target_arch = "wasm32"))]
use moonwater_seqio::FastqRecord;
use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastaWriter,
    FastqReader, FastqWriter, Format as PushFormat, LineWidth, PushSeqDecoder, PushSeqError,
    ReaderLimits, Record as PushRecord,
};

/// Input and output sequence format. Explicit scientific choice—never guessed.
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

/// Scientific configuration for `moonwater.seq-filter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    /// Inclusive lower bound on sequence length.
    pub min_length: u64,
    /// Inclusive upper bound on sequence length (must be >= `min_length`).
    pub max_length: u64,
    /// Inclusive upper bound on case-insensitive `N`/`n` bases.
    pub max_n_bases: u64,
    /// FASTA sequence line wrap width (`0` = unwrapped; must be `0` for FASTQ).
    pub line_width: usize,
}

impl Config {
    /// Maximum declared bound for length and N-count parameters.
    pub const MAX_BOUND: u64 = 1_000_000_000;
    /// Maximum declared FASTA wrap width.
    pub const MAX_LINE_WIDTH: usize = 1_000_000;

    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_length > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "minLength must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.max_length > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "maxLength must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.max_length < self.min_length {
            return Err(Error::InvalidConfig(format!(
                "maxLength ({}) must be >= minLength ({})",
                self.max_length, self.min_length
            )));
        }
        if self.max_n_bases > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "maxNBases must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.line_width > Self::MAX_LINE_WIDTH {
            return Err(Error::InvalidConfig(format!(
                "lineWidth must be from 0 through {}",
                Self::MAX_LINE_WIDTH
            )));
        }
        if self.format == Format::Fastq && self.line_width != 0 {
            return Err(Error::InvalidConfig(
                "lineWidth must be 0 when format is `fastq` (FASTQ is always four-line unwrapped)"
                    .to_string(),
            ));
        }
        Ok(())
    }

    fn fasta_line_width(&self) -> LineWidth {
        match NonZeroUsize::new(self.line_width) {
            Some(width) => LineWidth::Wrap(width),
            None => LineWidth::Unwrapped,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: Format::Fasta,
            min_length: 0,
            max_length: Self::MAX_BOUND,
            max_n_bases: Self::MAX_BOUND,
            line_width: 0,
        }
    }
}

/// Execution limits (Article 4 & 6). Bound memory and concurrency without changing scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single record by `moonwater-seqio`.
    pub max_record_bytes: usize,
    /// Explicit worker thread count (`>= 1`). Default `1` uses the single-threaded fast path.
    pub threads: usize,
}

impl Limits {
    /// Default explicit worker thread count (single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    pub const fn new(max_record_bytes: usize) -> Self {
        Self {
            max_record_bytes,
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
        Self::new(ReaderLimits::DEFAULT_MAX_RECORD_BYTES)
    }
}

/// Exact accounting report returned alongside the filtered byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FilterReport {
    pub records_read: u64,
    pub records_kept: u64,
    pub records_dropped: u64,
    pub bases_kept: u64,
}

/// Structured error returned by `moonwater.seq-filter`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA/FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// Invalid scientific configuration.
    InvalidConfig(String),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::SeqIo(err) if matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. })
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidConfig(_) => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

/// Evaluate exact length and case-insensitive `N`/`n` count predicates on one sequence.
#[inline]
pub fn keep_sequence(seq: &[u8], config: &Config) -> bool {
    let len = seq.len() as u64;
    if len < config.min_length || len > config.max_length {
        return false;
    }
    if config.max_n_bases >= len {
        return true;
    }
    let mut n_bases: u64 = 0;
    for chunk in seq.chunks(256) {
        let mut chunk_n: u32 = 0;
        for &byte in chunk {
            chunk_n += u32::from((byte | 0x20) == b'n');
        }
        n_bases += u64::from(chunk_n);
        if n_bases > config.max_n_bases {
            return false;
        }
    }
    true
}

/// Target payload bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_MAX_RECORDS: usize = 16_384;

#[cfg(not(target_arch = "wasm32"))]
struct FilterWorkBatch {
    batch_id: u64,
    headers: Vec<u8>,
    header_ends: Vec<usize>,
    seqs: Vec<u8>,
    seq_ends: Vec<usize>,
    quals: Vec<u8>,
    qual_ends: Vec<usize>,
    out_buf: Vec<u8>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FilterWorkBatch {
    fn new(is_fastq: bool) -> Self {
        Self {
            batch_id: 0,
            headers: Vec::with_capacity(64 * 1024),
            header_ends: Vec::with_capacity(2048),
            seqs: Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES),
            seq_ends: Vec::with_capacity(2048),
            quals: if is_fastq {
                Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES)
            } else {
                Vec::new()
            },
            qual_ends: if is_fastq {
                Vec::with_capacity(2048)
            } else {
                Vec::new()
            },
            out_buf: Vec::new(),
        }
    }

    fn reset(&mut self, batch_id: u64, out_buf: Vec<u8>) {
        self.batch_id = batch_id;
        self.headers.clear();
        self.header_ends.clear();
        self.seqs.clear();
        self.seq_ends.clear();
        self.quals.clear();
        self.qual_ends.clear();
        self.out_buf = out_buf;
    }

    fn push_fasta(&mut self, rec: &FastaRecord) {
        self.headers.extend_from_slice(&rec.header);
        self.header_ends.push(self.headers.len());
        self.seqs.extend_from_slice(&rec.seq);
        self.seq_ends.push(self.seqs.len());
    }

    fn push_fastq(&mut self, rec: &FastqRecord) {
        self.headers.extend_from_slice(&rec.header);
        self.header_ends.push(self.headers.len());
        self.seqs.extend_from_slice(&rec.seq);
        self.seq_ends.push(self.seqs.len());
        self.quals.extend_from_slice(&rec.qual);
        self.qual_ends.push(self.quals.len());
    }

    fn payload_bytes(&self) -> usize {
        self.headers.len() + self.seqs.len() + self.quals.len()
    }

    fn record_count(&self) -> usize {
        self.header_ends.len()
    }

    fn is_full(&self) -> bool {
        self.payload_bytes() >= PARALLEL_BATCH_TARGET_BYTES
            || self.header_ends.len() >= PARALLEL_BATCH_MAX_RECORDS
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FormattedBatch {
    bytes: Vec<u8>,
    records_read: u64,
    records_kept: u64,
    records_dropped: u64,
    bases_kept: u64,
}

#[cfg(not(target_arch = "wasm32"))]
fn process_filter_batch(
    batch: &FilterWorkBatch,
    config: &Config,
    out_buf: &mut Vec<u8>,
) -> Result<(u64, u64, u64, u64), Error> {
    out_buf.clear();
    let count = batch.record_count() as u64;
    let mut kept: u64 = 0;
    let mut dropped: u64 = 0;
    let mut bases_kept: u64 = 0;

    match config.format {
        Format::Fasta => {
            let mut w = FastaWriter::new(out_buf, config.fasta_line_width());
            let mut h_start = 0usize;
            let mut s_start = 0usize;
            for (&h_end, &s_end) in batch.header_ends.iter().zip(batch.seq_ends.iter()) {
                let header = &batch.headers[h_start..h_end];
                let seq = &batch.seqs[s_start..s_end];
                if keep_sequence(seq, config) {
                    w.write_record(header, seq)?;
                    kept += 1;
                    bases_kept += seq.len() as u64;
                } else {
                    dropped += 1;
                }
                h_start = h_end;
                s_start = s_end;
            }
        }
        Format::Fastq => {
            let mut w = FastqWriter::new(out_buf);
            let mut h_start = 0usize;
            let mut s_start = 0usize;
            let mut q_start = 0usize;
            for ((&h_end, &s_end), &q_end) in batch
                .header_ends
                .iter()
                .zip(batch.seq_ends.iter())
                .zip(batch.qual_ends.iter())
            {
                let header = &batch.headers[h_start..h_end];
                let seq = &batch.seqs[s_start..s_end];
                let qual = &batch.quals[q_start..q_end];
                if keep_sequence(seq, config) {
                    w.write_record(header, seq, qual)?;
                    kept += 1;
                    bases_kept += seq.len() as u64;
                } else {
                    dropped += 1;
                }
                h_start = h_end;
                s_start = s_end;
                q_start = q_end;
            }
        }
    }

    Ok((count, kept, dropped, bases_kept))
}

#[cfg(not(target_arch = "wasm32"))]
enum SeqBatchReader<R: BufRead> {
    Fasta(FastaReader<R>, FastaRecord),
    Fastq(FastqReader<R>, FastqRecord),
}

#[cfg(not(target_arch = "wasm32"))]
enum BatchReadStatus {
    Full,
    Eof,
    Err(SeqIoError),
}

#[cfg(not(target_arch = "wasm32"))]
impl<R: BufRead> SeqBatchReader<R> {
    fn new(reader: R, format: Format, limits: ReaderLimits) -> Self {
        match format {
            Format::Fasta => Self::Fasta(
                FastaReader::with_limits(reader, limits),
                FastaRecord::default(),
            ),
            Format::Fastq => Self::Fastq(
                FastqReader::with_limits(reader, limits),
                FastqRecord::default(),
            ),
        }
    }

    fn read_batch(&mut self, batch: &mut FilterWorkBatch) -> BatchReadStatus {
        match self {
            Self::Fasta(r, rec) => loop {
                match r.read_record(rec) {
                    Ok(true) => {
                        batch.push_fasta(rec);
                        if batch.is_full() {
                            return BatchReadStatus::Full;
                        }
                    }
                    Ok(false) => return BatchReadStatus::Eof,
                    Err(err) => return BatchReadStatus::Err(err),
                }
            },
            Self::Fastq(r, rec) => loop {
                match r.read_record(rec) {
                    Ok(true) => {
                        batch.push_fastq(rec);
                        if batch.is_full() {
                            return BatchReadStatus::Full;
                        }
                    }
                    Ok(false) => return BatchReadStatus::Eof,
                    Err(err) => return BatchReadStatus::Err(err),
                }
            },
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn seqio_io_error(err: std::io::Error) -> SeqIoError {
    struct FailFlush(Option<std::io::Error>);
    impl Write for FailFlush {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(self
                .0
                .take()
                .unwrap_or_else(|| std::io::Error::other("I/O error")))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(self
                .0
                .take()
                .unwrap_or_else(|| std::io::Error::other("I/O error")))
        }
    }
    FastaWriter::new(FailFlush(Some(err)), LineWidth::Unwrapped)
        .flush()
        .expect_err("FailFlush always returns Err")
}

/// Deterministic order-preserving parallel sequence filter (`Limits::threads > 1`,
/// ADR-0006 Pattern 2).
///
/// The calling thread owns both `reader` and `writer` (requiring no `Send` bounds)
/// and enforces the strict global in-flight budget `in_flight + reorder_buf.len()
/// <= 2 * threads`, making reorder-buffer deadlock impossible and bounding memory
/// to `O(threads * batch_size)`.
#[cfg(not(target_arch = "wasm32"))]
fn filter_sequences_parallel<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<FilterReport, Error> {
    use std::collections::BTreeMap;
    use std::sync::{mpsc, Arc, Mutex};

    let threads = limits.threads;
    let max_in_flight = threads.saturating_mul(2).max(2);
    let is_fastq = config.format == Format::Fastq;
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);

    let loop_res: Result<FilterReport, Error> = std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<FilterWorkBatch>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) =
            mpsc::sync_channel::<(u64, Result<FormattedBatch, Error>)>(max_in_flight);
        let (recycle_tx, recycle_rx) =
            mpsc::sync_channel::<FilterWorkBatch>(max_in_flight.saturating_add(threads));

        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            let rec_tx = recycle_tx.clone();
            handles.push(scope.spawn(move || loop {
                let batch = {
                    let guard = rx.lock().expect("seq-filter work queue poisoned");
                    guard.recv()
                };
                let Ok(mut batch) = batch else {
                    break;
                };

                let batch_id = batch.batch_id;
                let mut out_buf = std::mem::take(&mut batch.out_buf);

                let outcome = match process_filter_batch(&batch, config, &mut out_buf) {
                    Ok((records_read, records_kept, records_dropped, bases_kept)) => {
                        Ok(FormattedBatch {
                            bytes: out_buf,
                            records_read,
                            records_kept,
                            records_dropped,
                            bases_kept,
                        })
                    }
                    Err(err) => Err(err),
                };

                let _ = rec_tx.try_send(batch);
                if tx.send((batch_id, outcome)).is_err() {
                    break;
                }
            }));
        }

        // Drop coordinator's worker-side handles before entering the loop.
        drop(work_rx);
        drop(out_tx);
        drop(recycle_tx);

        let mut work_tx = Some(work_tx);
        let mut seq_reader = SeqBatchReader::new(reader, config.format, reader_limits);

        let mut next_read_batch: u64 = 0;
        let mut next_write_batch: u64 = 0;
        let mut in_flight: usize = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder_buf: BTreeMap<u64, Result<FormattedBatch, Error>> = BTreeMap::new();
        let mut free_out_bufs: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);
        let mut report = FilterReport::default();

        let result = loop {
            // 1. Drain any ready worker outputs without blocking.
            while let Ok((bid, outcome)) = out_rx.try_recv() {
                in_flight -= 1;
                reorder_buf.insert(bid, outcome);
            }

            // 2. Emit completed batches strictly in input order (`next_write_batch`).
            let mut emit_err: Option<Error> = None;
            while let Some(outcome) = reorder_buf.remove(&next_write_batch) {
                match outcome {
                    Ok(mut formatted) => {
                        if !formatted.bytes.is_empty() {
                            if let Err(io_err) = writer.write_all(&formatted.bytes) {
                                emit_err = Some(Error::SeqIo(seqio_io_error(io_err)));
                                break;
                            }
                        }
                        report.records_read += formatted.records_read;
                        report.records_kept += formatted.records_kept;
                        report.records_dropped += formatted.records_dropped;
                        report.bases_kept += formatted.bases_kept;
                        formatted.bytes.clear();
                        if free_out_bufs.len() < max_in_flight {
                            free_out_bufs.push(formatted.bytes);
                        }
                        next_write_batch += 1;
                    }
                    Err(err) => {
                        emit_err = Some(err);
                        break;
                    }
                }
            }
            if let Some(err) = emit_err {
                break Err(err);
            }

            // 3. All read batches written -> surface any trailing reader error or finish.
            if reader_done && next_write_batch == next_read_batch {
                if let Some(err) = reader_err.take() {
                    break Err(err);
                }
                break Ok(report);
            }

            // 4. Dispatch another batch if within the global in-flight budget,
            //    otherwise block on `out_rx.recv()` (`in_flight > 0` guaranteed).
            if !reader_done && (in_flight + reorder_buf.len()) < max_in_flight {
                let out_buf = free_out_bufs
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES + 64 * 1024));
                let mut batch = recycle_rx
                    .try_recv()
                    .unwrap_or_else(|_| FilterWorkBatch::new(is_fastq));
                batch.reset(next_read_batch, out_buf);

                let status = seq_reader.read_batch(&mut batch);
                let rec_count = batch.record_count();
                if rec_count > 0 {
                    if let Some(tx) = work_tx.as_ref() {
                        if tx.send(batch).is_ok() {
                            next_read_batch += 1;
                            in_flight += 1;
                        }
                    }
                } else if free_out_bufs.len() < max_in_flight {
                    free_out_bufs.push(std::mem::take(&mut batch.out_buf));
                }

                match status {
                    BatchReadStatus::Full => {}
                    BatchReadStatus::Eof => {
                        reader_done = true;
                        work_tx = None;
                    }
                    BatchReadStatus::Err(seq_err) => {
                        reader_err = Some(Error::SeqIo(seq_err));
                        reader_done = true;
                        work_tx = None;
                    }
                }
            } else {
                match out_rx.recv() {
                    Ok((bid, outcome)) => {
                        in_flight -= 1;
                        reorder_buf.insert(bid, outcome);
                    }
                    Err(_) => {
                        break Ok(report);
                    }
                }
            }
        };

        // Close channels explicitly before joining workers so none can block.
        drop(work_tx);
        drop(out_rx);
        for handle in handles {
            handle.join().expect("seq-filter worker thread panicked");
        }
        result
    });

    let report = loop_res?;
    writer
        .flush()
        .map_err(|e| Error::SeqIo(seqio_io_error(e)))?;
    Ok(report)
}

#[inline]
fn filter_fasta_record<W: Write>(
    header: &[u8],
    seq: &[u8],
    config: &Config,
    writer: &mut FastaWriter<W>,
    report: &mut FilterReport,
) -> Result<(), Error> {
    report.records_read += 1;
    if keep_sequence(seq, config) {
        writer.write_record(header, seq)?;
        report.records_kept += 1;
        report.bases_kept += seq.len() as u64;
    } else {
        report.records_dropped += 1;
    }
    Ok(())
}

#[inline]
fn filter_fastq_record<W: Write>(
    header: &[u8],
    seq: &[u8],
    qual: &[u8],
    config: &Config,
    writer: &mut FastqWriter<W>,
    report: &mut FilterReport,
) -> Result<(), Error> {
    report.records_read += 1;
    if keep_sequence(seq, config) {
        writer.write_record(header, seq, qual)?;
        report.records_kept += 1;
        report.bases_kept += seq.len() as u64;
    } else {
        report.records_dropped += 1;
    }
    Ok(())
}

/// Stream-filter plain-text FASTA or FASTQ records with O(1) record memory.
pub fn filter_sequences<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<FilterReport, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return filter_sequences_parallel(reader, writer, config, limits);
    }

    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut report = FilterReport::default();

    match config.format {
        Format::Fasta => {
            let mut r = FastaReader::with_limits(reader, reader_limits);
            let mut w = FastaWriter::new(writer, config.fasta_line_width());
            let mut rec = FastaRecord::default();
            while r.read_record(&mut rec)? {
                filter_fasta_record(&rec.header, &rec.seq, config, &mut w, &mut report)?;
            }
            w.flush()?;
        }
        Format::Fastq => {
            let mut r = FastqReader::with_limits(reader, reader_limits);
            let mut w = FastqWriter::new(writer);
            r.try_for_each_record(|rec| {
                filter_fastq_record(rec.header, rec.seq, rec.qual, config, &mut w, &mut report)
            })?;
            w.flush()?;
        }
    }

    Ok(report)
}

fn map_push_error(err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(seq_err) => Error::SeqIo(seq_err),
        PushSeqError::Callback(err) => err,
    }
}

/// Push-based incremental FASTA/FASTQ filter session (`moonwater-stream-v1`).
///
/// Shares exact filtering predicates and canonical record formatting with
/// [`filter_sequences`], emitting kept records incrementally on each [`Self::push`]
/// call so peak memory remains `O(1)` in record count.
pub struct FilterStream {
    config: Config,
    decoder: PushSeqDecoder,
    report: FilterReport,
}

impl FilterStream {
    /// Validate `config` and construct a push-streaming sequence filter session.
    pub fn new(config: Config, limits: &Limits) -> Result<Self, Error> {
        config.validate()?;
        let format = match config.format {
            Format::Fasta => PushFormat::Fasta,
            Format::Fastq => PushFormat::Fastq,
        };
        let reader_limits = ReaderLimits::new(limits.max_record_bytes);
        Ok(Self {
            config,
            decoder: PushSeqDecoder::with_limits(format, reader_limits),
            report: FilterReport::default(),
        })
    }

    fn emit_record(
        rec: &PushRecord,
        config: &Config,
        out: &mut Vec<u8>,
        report: &mut FilterReport,
    ) -> Result<(), Error> {
        match rec {
            PushRecord::Fasta(r) => {
                let mut w = FastaWriter::new(out, config.fasta_line_width());
                filter_fasta_record(&r.header, &r.seq, config, &mut w, report)
            }
            PushRecord::Fastq(r) => {
                let mut w = FastqWriter::new(out);
                filter_fastq_record(&r.header, &r.seq, &r.qual, config, &mut w, report)
            }
        }
    }

    /// Push the next input chunk, appending any newly kept records directly to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let report = &mut self.report;
        self.decoder
            .push(chunk, &mut |rec| {
                Self::emit_record(rec, config, out, report)
            })
            .map_err(map_push_error)
    }

    /// Signal EOF, flush any trailing pending record into `out`, and return [`FilterReport`].
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<FilterReport, Error> {
        let config = &self.config;
        let report = &mut self.report;
        self.decoder
            .finish(&mut |rec| Self::emit_record(rec, config, out, report))
            .map_err(map_push_error)?;
        Ok(self.report)
    }
}

/// Parse scientific configuration JSON for `moonwater.seq-filter`.
///
/// Requires `format`, `minLength`, `maxLength`, `maxNBases`, and `lineWidth`.
/// Rejects unknown keys, duplicate keys, nested values, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing format, minLength, maxLength, maxNBases, and lineWidth".to_string(),
        ));
    }

    let mut format: Option<Format> = None;
    let mut min_length: Option<u64> = None;
    let mut max_length: Option<u64> = None;
    let mut max_n_bases: Option<u64> = None;
    let mut line_width: Option<usize> = None;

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
            "minLength" => {
                if min_length.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `minLength`".to_string(),
                    ));
                }
                min_length = Some(p.parse_u64()?);
            }
            "maxLength" => {
                if max_length.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `maxLength`".to_string(),
                    ));
                }
                max_length = Some(p.parse_u64()?);
            }
            "maxNBases" => {
                if max_n_bases.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `maxNBases`".to_string(),
                    ));
                }
                max_n_bases = Some(p.parse_u64()?);
            }
            "lineWidth" => {
                if line_width.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `lineWidth`".to_string(),
                    ));
                }
                let val = p.parse_u64()?;
                let width = usize::try_from(val)
                    .map_err(|_| Error::InvalidConfig("lineWidth exceeds usize".to_string()))?;
                line_width = Some(width);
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

    let config = Config {
        format: format
            .ok_or_else(|| Error::InvalidConfig("missing required field `format`".to_string()))?,
        min_length: min_length.ok_or_else(|| {
            Error::InvalidConfig("missing required field `minLength`".to_string())
        })?,
        max_length: max_length.ok_or_else(|| {
            Error::InvalidConfig("missing required field `maxLength`".to_string())
        })?,
        max_n_bases: max_n_bases.ok_or_else(|| {
            Error::InvalidConfig("missing required field `maxNBases`".to_string())
        })?,
        line_width: line_width.ok_or_else(|| {
            Error::InvalidConfig("missing required field `lineWidth`".to_string())
        })?,
    };
    config.validate()?;
    Ok(config)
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

    fn parse_u64(&mut self) -> Result<u64, Error> {
        self.skip_ws();
        match self.peek() {
            Some('{' | '[') => {
                return Err(Error::InvalidConfig(
                    "nested config values are not supported".to_string(),
                ));
            }
            Some('"') => return Err(Error::InvalidConfig("expected an integer".to_string())),
            _ => {}
        }
        let start = self.i;
        if self.peek() == Some('0') {
            self.bump();
            if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(Error::InvalidConfig(
                    "leading zeros are not accepted".to_string(),
                ));
            }
        } else if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.bump();
            }
        } else {
            return Err(Error::InvalidConfig(
                "expected a non-negative integer".to_string(),
            ));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E' | '+' | '-')) {
            return Err(Error::InvalidConfig(
                "only non-negative integers are accepted".to_string(),
            ));
        }
        let text = &self.s[start..self.i];
        text.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("`{text}` exceeds u64")))
    }
}
