//! Moonwater Microtool: `moonwater.seq-revcomp`
//! Version: `1.0.0`
//! Contract: `specs/tools/seq-revcomp-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `sequences` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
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
//! use moonwater_seq_revcomp::{
//!     revcomp_sequences, Alphabet, Config, Format, Limits, UnknownBytePolicy,
//! };
//!
//! let fasta: &[u8] = b">primer1\nAACGtRY\n";
//! let config = Config {
//!     format: Format::Fasta,
//!     alphabet: Alphabet::Dna,
//!     unknown_byte_policy: UnknownBytePolicy::Reject,
//!     line_width: 0,
//! };
//! let mut out = Vec::new();
//! let report = revcomp_sequences(fasta, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records, 1);
//! assert_eq!(report.bases, 7);
//! assert_eq!(out, b">primer1\nRYaCGTT\n");
//! # Ok::<(), moonwater_seq_revcomp::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{BufRead, Write};
use std::num::NonZeroUsize;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastaWriter,
    FastqReader, FastqRecord, FastqWriter, Format as PushFormat, LineWidth, PushSeqDecoder,
    PushSeqError, ReaderLimits, Record as PushRecord,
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

/// Nucleic-acid IUPAC complement alphabet. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alphabet {
    /// DNA IUPAC alphabet (`A <-> T`, `a <-> t`; `U`/`u` is outside the alphabet).
    Dna,
    /// RNA IUPAC alphabet (`A <-> U`, `a <-> u`; `T`/`t` is outside the alphabet).
    Rna,
}

impl Alphabet {
    pub const fn as_str(self) -> &'static str {
        match self {
            Alphabet::Dna => "dna",
            Alphabet::Rna => "rna",
        }
    }
}

/// Policy for printable ASCII sequence bytes outside the selected IUPAC alphabet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownBytePolicy {
    /// Fail with `Error::InvalidAlphabetByte` (exit code 2). Default—prevents silent corruption.
    Reject,
    /// Preserve the non-IUPAC byte unchanged while still reversing its position.
    Keep,
}

impl UnknownBytePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            UnknownBytePolicy::Reject => "reject",
            UnknownBytePolicy::Keep => "keep",
        }
    }
}

/// Scientific configuration for `moonwater.seq-revcomp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    pub alphabet: Alphabet,
    pub unknown_byte_policy: UnknownBytePolicy,
    /// FASTA sequence line wrap width (`0` = unwrapped; must be `0` for FASTQ).
    pub line_width: usize,
}

impl Config {
    /// Maximum declared FASTA wrap width.
    pub const MAX_LINE_WIDTH: usize = 1_000_000;

    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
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
            alphabet: Alphabet::Dna,
            unknown_byte_policy: UnknownBytePolicy::Reject,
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

/// Exact accounting report returned alongside the reverse-complemented byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RevCompReport {
    pub records: u64,
    pub bases: u64,
}

/// Structured error returned by `moonwater.seq-revcomp`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA/FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// A sequence byte fell outside the configured DNA/RNA IUPAC alphabet under `Reject`.
    InvalidAlphabetByte {
        alphabet: Alphabet,
        byte: u8,
        record: u64,
        position: usize,
    },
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
            Error::InvalidAlphabetByte {
                alphabet,
                byte,
                record,
                position,
            } => {
                if byte.is_ascii_graphic() {
                    write!(
                        f,
                        "byte '{}' (0x{byte:02X}) at record {record} position {position} is outside the {} IUPAC alphabet",
                        *byte as char,
                        alphabet.as_str()
                    )
                } else {
                    write!(
                        f,
                        "byte 0x{byte:02X} at record {record} position {position} is outside the {} IUPAC alphabet",
                        alphabet.as_str()
                    )
                }
            }
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidAlphabetByte { .. } | Error::InvalidConfig(_) => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

const fn build_complement_table(a_pair: u8, keep_unknown: bool) -> [u8; 256] {
    let mut table = [0u8; 256];
    if keep_unknown {
        let mut i = 0;
        while i < 256 {
            table[i] = i as u8;
            i += 1;
        }
    }
    let a_pair_lower = a_pair + 32;
    table[b'A' as usize] = a_pair;
    table[a_pair as usize] = b'A';
    table[b'a' as usize] = a_pair_lower;
    table[a_pair_lower as usize] = b'a';
    table[b'C' as usize] = b'G';
    table[b'G' as usize] = b'C';
    table[b'c' as usize] = b'g';
    table[b'g' as usize] = b'c';
    table[b'R' as usize] = b'Y';
    table[b'Y' as usize] = b'R';
    table[b'r' as usize] = b'y';
    table[b'y' as usize] = b'r';
    table[b'S' as usize] = b'S';
    table[b's' as usize] = b's';
    table[b'W' as usize] = b'W';
    table[b'w' as usize] = b'w';
    table[b'K' as usize] = b'M';
    table[b'M' as usize] = b'K';
    table[b'k' as usize] = b'm';
    table[b'm' as usize] = b'k';
    table[b'B' as usize] = b'V';
    table[b'V' as usize] = b'B';
    table[b'b' as usize] = b'v';
    table[b'v' as usize] = b'b';
    table[b'D' as usize] = b'H';
    table[b'H' as usize] = b'D';
    table[b'd' as usize] = b'h';
    table[b'h' as usize] = b'd';
    table[b'N' as usize] = b'N';
    table[b'n' as usize] = b'n';
    table
}

const DNA_REJECT_TABLE: [u8; 256] = build_complement_table(b'T', false);
const RNA_REJECT_TABLE: [u8; 256] = build_complement_table(b'U', false);
const DNA_KEEP_TABLE: [u8; 256] = build_complement_table(b'T', true);
const RNA_KEEP_TABLE: [u8; 256] = build_complement_table(b'U', true);

/// Return the exact IUPAC complement of `byte` under `alphabet`, preserving ASCII case.
///
/// Returns `None` for any byte outside the 30-symbol IUPAC table (15 uppercase +
/// 15 lowercase) of the selected alphabet.
#[inline]
pub const fn complement_byte(byte: u8, alphabet: Alphabet) -> Option<u8> {
    let comp = match alphabet {
        Alphabet::Dna => DNA_REJECT_TABLE[byte as usize],
        Alphabet::Rna => RNA_REJECT_TABLE[byte as usize],
    };
    if comp == 0 {
        None
    } else {
        Some(comp)
    }
}

/// Reverse-complement `seq` in place in `O(seq.len())` time and `O(1)` extra space.
///
/// Uses branchless 256-byte IUPAC lookup tables and scans left-to-right under
/// `UnknownBytePolicy::Reject` so the lowest offending byte position is always
/// reported deterministically.
pub fn revcomp_in_place(
    seq: &mut [u8],
    alphabet: Alphabet,
    policy: UnknownBytePolicy,
    record: u64,
) -> Result<(), Error> {
    match policy {
        UnknownBytePolicy::Keep => {
            let table = match alphabet {
                Alphabet::Dna => &DNA_KEEP_TABLE,
                Alphabet::Rna => &RNA_KEEP_TABLE,
            };
            let mut lo = 0;
            let mut hi = seq.len();
            while lo < hi {
                hi -= 1;
                let left = table[seq[lo] as usize];
                let right = table[seq[hi] as usize];
                seq[lo] = right;
                seq[hi] = left;
                lo += 1;
            }
            Ok(())
        }
        UnknownBytePolicy::Reject => {
            let table = match alphabet {
                Alphabet::Dna => &DNA_REJECT_TABLE,
                Alphabet::Rna => &RNA_REJECT_TABLE,
            };
            for (position, slot) in seq.iter_mut().enumerate() {
                let comp = table[*slot as usize];
                if comp == 0 {
                    return Err(Error::InvalidAlphabetByte {
                        alphabet,
                        byte: *slot,
                        record,
                        position,
                    });
                }
                *slot = comp;
            }
            seq.reverse();
            Ok(())
        }
    }
}

/// Target payload bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;

#[cfg(not(target_arch = "wasm32"))]
struct RevcompWorkBatch {
    batch_id: u64,
    first_record: u64,
    headers: Vec<u8>,
    header_ends: Vec<usize>,
    seqs: Vec<u8>,
    seq_ends: Vec<usize>,
    quals: Vec<u8>,
    qual_ends: Vec<usize>,
    out_buf: Vec<u8>,
}

#[cfg(not(target_arch = "wasm32"))]
impl RevcompWorkBatch {
    fn new(is_fastq: bool) -> Self {
        Self {
            batch_id: 0,
            first_record: 0,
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

    fn reset(&mut self, batch_id: u64, first_record: u64, out_buf: Vec<u8>) {
        self.batch_id = batch_id;
        self.first_record = first_record;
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
}

#[cfg(not(target_arch = "wasm32"))]
struct FormattedBatch {
    bytes: Vec<u8>,
    records: u64,
    bases: u64,
}

#[cfg(not(target_arch = "wasm32"))]
fn process_revcomp_batch(
    batch: &mut RevcompWorkBatch,
    config: &Config,
    out_buf: &mut Vec<u8>,
) -> Result<(u64, u64), Error> {
    out_buf.clear();
    let count = batch.record_count();
    let mut bases: u64 = 0;

    match config.format {
        Format::Fasta => {
            let mut w = FastaWriter::new(out_buf, config.fasta_line_width());
            let mut h_start = 0usize;
            let mut s_start = 0usize;
            for (idx, (&h_end, &s_end)) in batch
                .header_ends
                .iter()
                .zip(batch.seq_ends.iter())
                .enumerate()
            {
                let record_idx = batch.first_record + idx as u64;
                let header = &batch.headers[h_start..h_end];
                let seq = &mut batch.seqs[s_start..s_end];
                revcomp_in_place(seq, config.alphabet, config.unknown_byte_policy, record_idx)?;
                w.write_record(header, seq)?;
                bases += seq.len() as u64;
                h_start = h_end;
                s_start = s_end;
            }
        }
        Format::Fastq => {
            let mut w = FastqWriter::new(out_buf);
            let mut h_start = 0usize;
            let mut s_start = 0usize;
            let mut q_start = 0usize;
            for (idx, ((&h_end, &s_end), &q_end)) in batch
                .header_ends
                .iter()
                .zip(batch.seq_ends.iter())
                .zip(batch.qual_ends.iter())
                .enumerate()
            {
                let record_idx = batch.first_record + idx as u64;
                let header = &batch.headers[h_start..h_end];
                let seq = &mut batch.seqs[s_start..s_end];
                let qual = &mut batch.quals[q_start..q_end];
                revcomp_in_place(seq, config.alphabet, config.unknown_byte_policy, record_idx)?;
                qual.reverse();
                w.write_record(header, seq, qual)?;
                bases += seq.len() as u64;
                h_start = h_end;
                s_start = s_end;
                q_start = q_end;
            }
        }
    }

    Ok((count as u64, bases))
}

#[cfg(not(target_arch = "wasm32"))]
enum SeqBatchReader<R: BufRead> {
    Fasta(FastaReader<R>, FastaRecord),
    Fastq(FastqReader<R>, FastqRecord),
}

#[cfg(not(target_arch = "wasm32"))]
enum BatchReadStatus {
    /// Batch filled (may be followed by more records).
    Full,
    /// Reached clean EOF (batch may contain trailing records or be empty).
    Eof,
    /// Reader hit a `SeqIoError` after any records already placed in `batch`.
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

    fn read_batch(&mut self, batch: &mut RevcompWorkBatch) -> BatchReadStatus {
        match self {
            Self::Fasta(r, rec) => loop {
                match r.read_record(rec) {
                    Ok(true) => {
                        batch.push_fasta(rec);
                        if batch.payload_bytes() >= PARALLEL_BATCH_TARGET_BYTES {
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
                        if batch.payload_bytes() >= PARALLEL_BATCH_TARGET_BYTES {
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

/// Deterministic order-preserving parallel reverse-complement transform
/// (`Limits::threads > 1`, ADR-0006 Pattern 2).
///
/// The calling thread owns both `reader` and `writer` (requiring no `Send` bounds)
/// and enforces a strict global in-flight budget `in_flight + reorder_buf.len() <=
/// 2 * threads` across `work_queue + workers + out_queue + reorder_buf`, making
/// reorder-buffer deadlock impossible and bounding memory to `O(threads * batch_size)`.
#[cfg(not(target_arch = "wasm32"))]
fn revcomp_sequences_parallel<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RevCompReport, Error> {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    let threads = limits.threads;
    let max_in_flight = threads.saturating_mul(2).max(2);
    let is_fastq = config.format == Format::Fastq;
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);

    let loop_res: Result<RevCompReport, Error> = std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<RevcompWorkBatch>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) =
            mpsc::sync_channel::<(u64, Result<FormattedBatch, Error>)>(max_in_flight);
        let (recycle_tx, recycle_rx) =
            mpsc::sync_channel::<RevcompWorkBatch>(max_in_flight.saturating_add(threads));
        let earliest_error_batch = Arc::new(AtomicU64::new(u64::MAX));

        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error_batch);
            handles.push(scope.spawn(move || loop {
                let batch = {
                    let guard = rx.lock().expect("seq-revcomp work queue poisoned");
                    guard.recv()
                };
                let Ok(mut batch) = batch else {
                    break;
                };

                let batch_id = batch.batch_id;
                let mut out_buf = std::mem::take(&mut batch.out_buf);

                if batch_id > err_fence.load(Ordering::Acquire) {
                    let _ = rec_tx.try_send(batch);
                    if tx
                        .send((
                            batch_id,
                            Ok(FormattedBatch {
                                bytes: out_buf,
                                records: 0,
                                bases: 0,
                            }),
                        ))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }

                let outcome = match process_revcomp_batch(&mut batch, config, &mut out_buf) {
                    Ok((records, bases)) => Ok(FormattedBatch {
                        bytes: out_buf,
                        records,
                        bases,
                    }),
                    Err(err) => {
                        err_fence.fetch_min(batch_id, Ordering::AcqRel);
                        Err(err)
                    }
                };

                let _ = rec_tx.try_send(batch);
                if tx.send((batch_id, outcome)).is_err() {
                    break;
                }
            }));
        }

        // Drop coordinator's copies of worker-side handles before entering the loop.
        drop(work_rx);
        drop(out_tx);
        drop(recycle_tx);

        let mut work_tx = Some(work_tx);
        let mut seq_reader = SeqBatchReader::new(reader, config.format, reader_limits);

        let mut next_read_batch: u64 = 0;
        let mut next_write_batch: u64 = 0;
        let mut next_record: u64 = 0;
        let mut in_flight: usize = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder_buf: BTreeMap<u64, Result<FormattedBatch, Error>> = BTreeMap::new();
        let mut free_out_bufs: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);
        let mut report = RevCompReport::default();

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
                        report.records += formatted.records;
                        report.bases += formatted.bases;
                        formatted.bytes.clear();
                        if free_out_bufs.len() < max_in_flight {
                            free_out_bufs.push(formatted.bytes);
                        }
                        next_write_batch += 1;
                    }
                    Err(err) => {
                        // All earlier batches succeeded; this is the exact earliest error.
                        emit_err = Some(err);
                        break;
                    }
                }
            }
            if let Some(err) = emit_err {
                break Err(err);
            }

            // 3. Stop reading further batches once an earlier worker batch errored.
            if !reader_done && next_read_batch > earliest_error_batch.load(Ordering::Acquire) {
                reader_done = true;
                work_tx = None;
            }

            // 4. All read batches written -> surface any trailing reader error or finish.
            if reader_done && next_write_batch == next_read_batch {
                if let Some(err) = reader_err.take() {
                    break Err(err);
                }
                break Ok(report);
            }

            // 5. Dispatch another batch if within the global in-flight budget,
            //    otherwise block on `out_rx.recv()` (`in_flight > 0` guaranteed).
            if !reader_done && (in_flight + reorder_buf.len()) < max_in_flight {
                let out_buf = free_out_bufs
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES + 64 * 1024));
                let mut batch = recycle_rx
                    .try_recv()
                    .unwrap_or_else(|_| RevcompWorkBatch::new(is_fastq));
                batch.reset(next_read_batch, next_record, out_buf);

                let status = seq_reader.read_batch(&mut batch);
                let rec_count = batch.record_count() as u64;
                if rec_count > 0 {
                    next_record += rec_count;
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
            handle.join().expect("seq-revcomp worker thread panicked");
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
fn revcomp_fasta_record<W: Write>(
    header: &[u8],
    seq: &mut [u8],
    config: &Config,
    writer: &mut FastaWriter<W>,
    report: &mut RevCompReport,
) -> Result<(), Error> {
    revcomp_in_place(
        seq,
        config.alphabet,
        config.unknown_byte_policy,
        report.records,
    )?;
    writer.write_record(header, seq)?;
    report.records += 1;
    report.bases += seq.len() as u64;
    Ok(())
}

#[inline]
fn revcomp_fastq_record<W: Write>(
    header: &[u8],
    seq: &mut [u8],
    qual: &mut [u8],
    config: &Config,
    writer: &mut FastqWriter<W>,
    report: &mut RevCompReport,
) -> Result<(), Error> {
    revcomp_in_place(
        seq,
        config.alphabet,
        config.unknown_byte_policy,
        report.records,
    )?;
    qual.reverse();
    writer.write_record(header, seq, qual)?;
    report.records += 1;
    report.bases += seq.len() as u64;
    Ok(())
}

/// Stream-reverse-complement plain-text FASTA or FASTQ records with O(1) record memory.
///
/// Preserves record order, verbatim headers, and sequence case; reverses FASTQ
/// quality bytes in lockstep with sequences.
pub fn revcomp_sequences<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RevCompReport, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return revcomp_sequences_parallel(reader, writer, config, limits);
    }

    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut report = RevCompReport::default();

    match config.format {
        Format::Fasta => {
            let mut r = FastaReader::with_limits(reader, reader_limits);
            let mut w = FastaWriter::new(writer, config.fasta_line_width());
            let mut rec = FastaRecord::default();
            while r.read_record(&mut rec)? {
                revcomp_fasta_record(&rec.header, &mut rec.seq, config, &mut w, &mut report)?;
            }
            w.flush()?;
        }
        Format::Fastq => {
            let mut r = FastqReader::with_limits(reader, reader_limits);
            let mut w = FastqWriter::new(writer);
            let mut rec = FastqRecord::default();
            while r.read_record(&mut rec)? {
                revcomp_fastq_record(
                    &rec.header,
                    &mut rec.seq,
                    &mut rec.qual,
                    config,
                    &mut w,
                    &mut report,
                )?;
            }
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

/// Push-based incremental FASTA/FASTQ reverse-complement session (`moonwater-stream-v1`).
///
/// Shares [`revcomp_in_place`] and canonical formatting with [`revcomp_sequences`],
/// emitting transformed records incrementally on each [`Self::push`] call while
/// reusing internal scratch buffers in `O(1)` record memory.
pub struct RevCompStream {
    config: Config,
    decoder: PushSeqDecoder,
    report: RevCompReport,
    seq_buf: Vec<u8>,
    qual_buf: Vec<u8>,
}

impl RevCompStream {
    /// Validate `config` and construct a push-streaming reverse-complement session.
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
            report: RevCompReport::default(),
            seq_buf: Vec::new(),
            qual_buf: Vec::new(),
        })
    }

    fn emit_record(
        rec: &PushRecord,
        config: &Config,
        seq_buf: &mut Vec<u8>,
        qual_buf: &mut Vec<u8>,
        out: &mut Vec<u8>,
        report: &mut RevCompReport,
    ) -> Result<(), Error> {
        match rec {
            PushRecord::Fasta(r) => {
                seq_buf.clear();
                seq_buf.extend_from_slice(&r.seq);
                let mut w = FastaWriter::new(out, config.fasta_line_width());
                revcomp_fasta_record(&r.header, seq_buf, config, &mut w, report)
            }
            PushRecord::Fastq(r) => {
                seq_buf.clear();
                seq_buf.extend_from_slice(&r.seq);
                qual_buf.clear();
                qual_buf.extend_from_slice(&r.qual);
                let mut w = FastqWriter::new(out);
                revcomp_fastq_record(&r.header, seq_buf, qual_buf, config, &mut w, report)
            }
        }
    }

    /// Push the next input chunk, appending newly transformed records directly to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let seq_buf = &mut self.seq_buf;
        let qual_buf = &mut self.qual_buf;
        let report = &mut self.report;
        self.decoder
            .push(chunk, &mut |rec| {
                Self::emit_record(rec, config, seq_buf, qual_buf, out, report)
            })
            .map_err(map_push_error)
    }

    /// Signal EOF, flush any trailing pending record into `out`, and return [`RevCompReport`].
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<RevCompReport, Error> {
        let config = &self.config;
        let seq_buf = &mut self.seq_buf;
        let qual_buf = &mut self.qual_buf;
        let report = &mut self.report;
        self.decoder
            .finish(&mut |rec| Self::emit_record(rec, config, seq_buf, qual_buf, out, report))
            .map_err(map_push_error)?;
        Ok(self.report)
    }
}

/// Parse scientific configuration JSON for `moonwater.seq-revcomp`.
///
/// Requires `format`, `alphabet`, `unknownBytePolicy`, and `lineWidth`.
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
            "config is missing format, alphabet, unknownBytePolicy, and lineWidth".to_string(),
        ));
    }

    let mut format: Option<Format> = None;
    let mut alphabet: Option<Alphabet> = None;
    let mut unknown_byte_policy: Option<UnknownBytePolicy> = None;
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
            "unknownBytePolicy" => {
                if unknown_byte_policy.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `unknownBytePolicy`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                unknown_byte_policy = Some(match val.as_str() {
                    "reject" => UnknownBytePolicy::Reject,
                    "keep" => UnknownBytePolicy::Keep,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported unknownBytePolicy `{other}`; expected `reject` or `keep`"
                        )));
                    }
                });
            }
            "lineWidth" => {
                if line_width.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `lineWidth`".to_string(),
                    ));
                }
                let raw = p.parse_u64()?;
                let width = usize::try_from(raw)
                    .map_err(|_| Error::InvalidConfig("lineWidth exceeds platform usize".into()))?;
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
            "unexpected trailing content after JSON object".to_string(),
        ));
    }

    let config = Config {
        format: format.ok_or_else(|| Error::InvalidConfig("missing required `format`".into()))?,
        alphabet: alphabet
            .ok_or_else(|| Error::InvalidConfig("missing required `alphabet`".into()))?,
        unknown_byte_policy: unknown_byte_policy
            .ok_or_else(|| Error::InvalidConfig("missing required `unknownBytePolicy`".into()))?,
        line_width: line_width
            .ok_or_else(|| Error::InvalidConfig("missing required `lineWidth`".into()))?,
    };
    config.validate()?;
    Ok(config)
}

/// Minimal zero-dependency JSON parser for flat config objects (strings and non-negative integers).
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
