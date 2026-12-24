//! Moonwater Microtool: `moonwater.seq-qual`
//! Version: `1.0.0`
//! Contract: `specs/tools/seq-qual-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `reads` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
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
//! use moonwater_seq_qual::{compute_qual_summary, Config, Encoding, Limits};
//!
//! let fastq: &[u8] = b"@r1\nACGT\n+\n!5?I\n";
//! let summary = compute_qual_summary(fastq, &Config::new(Encoding::Phred33), &Limits::default())?;
//! assert_eq!(summary.record_count, 1);
//! assert_eq!(summary.total_bases, 4);
//! assert_eq!(summary.min_q, Some(0));
//! assert_eq!(summary.max_q, Some(40));
//! assert_eq!(summary.q20_bases, 3);
//! assert_eq!(summary.q30_bases, 2);
//! assert_eq!(summary.sum_q, 90);
//! # Ok::<(), moonwater_seq_qual::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastqReader, Format as PushFormat,
    PushSeqDecoder, PushSeqError, ReaderLimits,
};

/// Phred ASCII quality encoding. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// Sanger / modern Illumina 1.8+ (`ASCII 33..=126` → `Q 0..=93`).
    Phred33,
    /// Legacy Illumina 1.3–1.7 (`ASCII 64..=126` → `Q 0..=62`).
    Phred64,
}

impl Encoding {
    pub const fn as_str(self) -> &'static str {
        match self {
            Encoding::Phred33 => "phred33",
            Encoding::Phred64 => "phred64",
        }
    }

    pub const fn ascii_offset(self) -> u8 {
        match self {
            Encoding::Phred33 => 33,
            Encoding::Phred64 => 64,
        }
    }
}

/// Scientific configuration for `moonwater.seq-qual`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub encoding: Encoding,
}

impl Config {
    pub const fn new(encoding: Encoding) -> Self {
        Self { encoding }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new(Encoding::Phred33)
    }
}

/// Execution limits (Article 4 & 6). Bound memory and concurrency without changing scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single FASTQ record by `moonwater-seqio`.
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

/// One non-zero bin in the exact Phred score histogram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QBin {
    pub q: u8,
    pub count: u64,
}

/// Exact Phred quality summary produced by `moonwater.seq-qual`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualSummary {
    pub encoding: Encoding,
    pub record_count: u64,
    pub empty_record_count: u64,
    pub total_bases: u64,
    pub min_q: Option<u8>,
    pub max_q: Option<u8>,
    pub median_q: Option<u8>,
    pub sum_q: u64,
    pub q20_bases: u64,
    pub q30_bases: u64,
    pub q_histogram: Vec<QBin>,
}

impl QualSummary {
    /// Derived mean Phred score (`sum_q / total_bases`), or `None` when `total_bases == 0`.
    pub fn mean_q(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.sum_q as f64 / self.total_bases as f64)
        }
    }

    /// Derived fraction of bases with `Q >= 20`, or `None` when `total_bases == 0`.
    pub fn q20_fraction(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.q20_bases as f64 / self.total_bases as f64)
        }
    }

    /// Derived fraction of bases with `Q >= 30`, or `None` when `total_bases == 0`.
    pub fn q30_fraction(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.q30_bases as f64 / self.total_bases as f64)
        }
    }

    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact integers, explicit `null` for undefined summary fields, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.q_histogram.len() * 24);
        let _ = write!(
            out,
            "{{\"emptyRecordCount\":{},\"encoding\":\"{}\",\"maxQ\":{},\"medianQ\":{},\"minQ\":{},\"q20Bases\":{},\"q30Bases\":{},\"qHistogram\":[",
            self.empty_record_count,
            self.encoding.as_str(),
            opt_u8_json(self.max_q),
            opt_u8_json(self.median_q),
            opt_u8_json(self.min_q),
            self.q20_bases,
            self.q30_bases,
        );
        for (i, bin) in self.q_histogram.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"count\":{},\"q\":{}}}", bin.count, bin.q);
        }
        let _ = write!(
            out,
            "],\"recordCount\":{},\"sumQ\":{},\"totalBases\":{}}}",
            self.record_count, self.sum_q, self.total_bases
        );
        out.into_bytes()
    }
}

fn opt_u8_json(value: Option<u8>) -> String {
    match value {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    }
}

/// Structured error returned by `moonwater.seq-qual`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// A quality byte fell below the configured Phred encoding's ASCII offset.
    InvalidQualityScore {
        encoding: Encoding,
        byte: u8,
        record: u64,
        position: usize,
    },
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Cumulative base count or quality sum overflowed `u64`.
    Overflow,
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            Error::InvalidQualityScore { .. } | Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidQualityScore {
                encoding,
                byte,
                record,
                position,
            } => write!(
                f,
                "quality byte '{}' (0x{byte:02X}) at record {record} position {position} is below {} ASCII offset {}",
                *byte as char,
                encoding.as_str(),
                encoding.ascii_offset()
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "cumulative base count or quality sum overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidQualityScore { .. } | Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

struct QualAccumulator {
    encoding: Encoding,
    offset: u8,
    record_count: u64,
    empty_record_count: u64,
    total_bases: u64,
    /// 4-way striped byte histogram indexed directly by raw ASCII byte (avoids
    /// per-byte bounds checks and store-to-load forwarding stalls on repeated Q scores).
    hist: [[u64; 256]; 4],
}

impl QualAccumulator {
    fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            offset: encoding.ascii_offset(),
            record_count: 0,
            empty_record_count: 0,
            total_bases: 0,
            hist: [[0u64; 256]; 4],
        }
    }

    fn push_record_at(&mut self, qual: &[u8], record_idx: u64) -> Result<(), Error> {
        let len = qual.len() as u64;
        self.total_bases = self.total_bases.checked_add(len).ok_or(Error::Overflow)?;
        if len == 0 {
            self.empty_record_count += 1;
        } else {
            // `moonwater-seqio` already guarantees every quality byte is in `0x21..=0x7E` (`33..=126`).
            // For `phred64` (offset 64), reject any byte `< 64` deterministically at lowest index.
            if self.offset > 33 {
                if let Some(position) = qual.iter().position(|&b| b < self.offset) {
                    return Err(Error::InvalidQualityScore {
                        encoding: self.encoding,
                        byte: qual[position],
                        record: record_idx,
                        position,
                    });
                }
            }
            let (chunks, rem) = qual.as_chunks::<4>();
            for &[b0, b1, b2, b3] in chunks {
                self.hist[0][b0 as usize] += 1;
                self.hist[1][b1 as usize] += 1;
                self.hist[2][b2 as usize] += 1;
                self.hist[3][b3 as usize] += 1;
            }
            for &byte in rem {
                self.hist[0][byte as usize] += 1;
            }
        }
        self.record_count += 1;
        Ok(())
    }

    fn merge_from(&mut self, other: QualAccumulator) -> Result<(), Error> {
        self.record_count = self
            .record_count
            .checked_add(other.record_count)
            .ok_or(Error::Overflow)?;
        self.empty_record_count = self
            .empty_record_count
            .checked_add(other.empty_record_count)
            .ok_or(Error::Overflow)?;
        self.total_bases = self
            .total_bases
            .checked_add(other.total_bases)
            .ok_or(Error::Overflow)?;
        for ascii in 33usize..=126usize {
            let other_sum = other.hist[0][ascii]
                + other.hist[1][ascii]
                + other.hist[2][ascii]
                + other.hist[3][ascii];
            self.hist[0][ascii] = self.hist[0][ascii]
                .checked_add(other_sum)
                .ok_or(Error::Overflow)?;
        }
        Ok(())
    }

    fn finish(self) -> Result<QualSummary, Error> {
        let mut min_q: Option<u8> = None;
        let mut max_q: Option<u8> = None;
        let mut median_q: Option<u8> = None;
        let mut sum_q: u64 = 0;
        let mut q20_bases: u64 = 0;
        let mut q30_bases: u64 = 0;
        let mut q_histogram = Vec::new();

        let mut cum: u128 = 0;
        let total_u128 = u128::from(self.total_bases);

        for ascii in self.offset..=126u8 {
            let idx = usize::from(ascii);
            let count =
                self.hist[0][idx] + self.hist[1][idx] + self.hist[2][idx] + self.hist[3][idx];
            if count == 0 {
                continue;
            }
            let q = ascii - self.offset;
            if min_q.is_none() {
                min_q = Some(q);
            }
            max_q = Some(q);

            cum += u128::from(count);
            if median_q.is_none() && cum * 2 >= total_u128 {
                median_q = Some(q);
            }

            let contrib = u64::from(q).checked_mul(count).ok_or(Error::Overflow)?;
            sum_q = sum_q.checked_add(contrib).ok_or(Error::Overflow)?;
            if q >= 20 {
                q20_bases += count;
            }
            if q >= 30 {
                q30_bases += count;
            }
            q_histogram.push(QBin { q, count });
        }

        Ok(QualSummary {
            encoding: self.encoding,
            record_count: self.record_count,
            empty_record_count: self.empty_record_count,
            total_bases: self.total_bases,
            min_q,
            max_q,
            median_q,
            sum_q,
            q20_bases,
            q30_bases,
            q_histogram,
        })
    }
}

/// Target raw FASTQ bytes per work chunk when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;

/// Deterministic chunk-parallel Phred quality reducer (`Limits::threads > 1`, ADR-0006 Pattern 1).
///
/// The calling thread splits raw 4-line FASTQ chunks via [`FastqReader::read_raw_chunk`],
/// while workers parse, validate ASCII/Phred bounds, and tally local 94-bin Phred
/// histograms in parallel via [`FastqReader::with_offsets`] and zero-copy
/// [`FastqReader::try_for_each_record`]. Exact single-threaded error precedence is
/// preserved via an `AtomicU64` earliest-error fence.
#[cfg(not(target_arch = "wasm32"))]
fn compute_qual_summary_parallel<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<QualSummary, Error> {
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

    let (reader_err, mut worker_results) = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error);
            let encoding = config.encoding;
            handles.push(scope.spawn(move || {
                let mut acc = QualAccumulator::new(encoding);
                let mut first_err: Option<(u64, Error)> = None;

                loop {
                    let chunk = {
                        let guard = rx.lock().expect("seq-qual work queue poisoned");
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
                        rec_idx += 1;
                        acc.push_record_at(rec.qual, idx).map_err(WorkerStop::Tool)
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
                                let err_idx = rec_idx.saturating_sub(1);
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

        // Drop coordinator's worker-side handles immediately so early worker exit unblocks `send`.
        drop(work_rx);
        drop(recycle_tx);

        let mut reader_err: Option<(u64, Error)> = None;
        let mut fq = FastqReader::with_limits(reader, reader_limits);

        loop {
            if fq.records_read() >= earliest_error.load(Ordering::Acquire) {
                break;
            }
            let mut bytes = recycle_rx
                .try_recv()
                .unwrap_or_else(|_| Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES));
            match fq.read_raw_chunk(PARALLEL_BATCH_TARGET_BYTES, &mut bytes) {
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
                    let err_rec = fq.records_read();
                    earliest_error.fetch_min(err_rec, Ordering::AcqRel);
                    reader_err = Some((err_rec, Error::SeqIo(seq_err)));
                    break;
                }
            }
        }

        drop(work_tx);

        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            results.push(handle.join().expect("seq-qual worker thread panicked"));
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

    let mut merged = QualAccumulator::new(config.encoding);
    for (other, _) in worker_results {
        merged.merge_from(other)?;
    }

    merged.finish()
}

/// Stream-compute exact Phred quality summary statistics over plain-text FASTQ
/// in `O(B)` time and `O(L_max)` space (single reused record buffer + fixed
/// 94-entry stack histogram).
pub fn compute_qual_summary<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<QualSummary, Error> {
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return compute_qual_summary_parallel(reader, config, limits);
    }

    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut fq = FastqReader::with_limits(reader, reader_limits);
    let mut acc = QualAccumulator::new(config.encoding);

    fq.try_for_each_record(|rec| {
        let record_idx = acc.record_count;
        acc.push_record_at(rec.qual, record_idx)
    })?;

    acc.finish()
}

fn map_push_error(err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(seq_err) => Error::SeqIo(seq_err),
        PushSeqError::Callback(err) => err,
    }
}

/// Push-based incremental FASTQ Phred quality summary session (`moonwater-stream-v1`).
///
/// Shares [`QualAccumulator`] with [`compute_qual_summary`], producing bit-for-bit
/// identical [`QualSummary`] across arbitrary push chunk boundaries in `O(1)` RAM.
pub struct QualStream {
    decoder: PushSeqDecoder,
    acc: QualAccumulator,
}

impl QualStream {
    /// Construct a push-streaming FASTQ quality summary session.
    pub fn new(config: &Config, limits: &Limits) -> Self {
        let reader_limits = ReaderLimits::new(limits.max_record_bytes);
        Self {
            decoder: PushSeqDecoder::with_limits(PushFormat::Fastq, reader_limits),
            acc: QualAccumulator::new(config.encoding),
        }
    }

    /// Push the next chunk of plain-text FASTQ bytes.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let acc = &mut self.acc;
        self.decoder
            .push(chunk, &mut |rec| {
                let record_idx = acc.record_count;
                let qual = rec
                    .qual()
                    .expect("FASTQ push decoder always emits FASTQ records");
                acc.push_record_at(qual, record_idx)
            })
            .map_err(map_push_error)
    }

    /// Signal EOF, validate any trailing record, and return exact [`QualSummary`].
    pub fn finish(mut self) -> Result<QualSummary, Error> {
        let acc = &mut self.acc;
        self.decoder
            .finish(&mut |rec| {
                let record_idx = acc.record_count;
                let qual = rec
                    .qual()
                    .expect("FASTQ push decoder always emits FASTQ records");
                acc.push_record_at(qual, record_idx)
            })
            .map_err(map_push_error)?;
        self.acc.finish()
    }
}

/// Record-level `moonwater.seq-qual` sink for fused single-pass FASTQ pipelines
/// (Constitution Article 13).
///
/// Shares 100% of Phred quality validation and exact histogram aggregation with
/// [`compute_qual_summary`] without intermediate FASTQ serialization and re-parsing.
pub struct SeqQualRecordSink {
    acc: QualAccumulator,
}

impl SeqQualRecordSink {
    /// Construct a record-level FASTQ quality sink with explicit Phred encoding config.
    pub fn new(config: &Config) -> Self {
        Self {
            acc: QualAccumulator::new(config.encoding),
        }
    }

    /// Observe one decoded FASTQ quality slice from a shared fused FASTQ reader.
    pub fn observe_qual(&mut self, qual: &[u8]) -> Result<(), Error> {
        let record_idx = self.acc.record_count;
        self.acc.push_record_at(qual, record_idx)
    }

    /// Returns `true` when Phred+64 encoding can reject printable ASCII bytes below `'@'`.
    pub const fn rejects_low_quality(&self) -> bool {
        self.acc.offset > 33
    }

    /// Merge another [`SeqQualRecordSink`] into `self` associatively (deterministic across thread counts).
    pub fn merge(&mut self, other: Self) -> Result<(), Error> {
        self.acc.merge_from(other.acc)
    }

    /// Finalize exact [`QualSummary`].
    pub fn finish(self) -> Result<QualSummary, Error> {
        self.acc.finish()
    }
}

/// Parse scientific configuration JSON for `moonwater.seq-qual`.
///
/// Requires `{"encoding":"phred33"|"phred64"}`; rejects unknown keys, duplicate
/// keys, nested values, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing required field `encoding`".to_string(),
        ));
    }

    let mut encoding: Option<Encoding> = None;

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "encoding" => {
                if encoding.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `encoding`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                encoding = Some(match val.as_str() {
                    "phred33" => Encoding::Phred33,
                    "phred64" => Encoding::Phred64,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported encoding `{other}`; expected `phred33` or `phred64`"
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

    let encoding =
        encoding.ok_or_else(|| Error::InvalidConfig("missing required `encoding`".to_string()))?;
    Ok(Config::new(encoding))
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
}
