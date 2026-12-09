//! Moonwater Microtool: `moonwater.vcf-stats`
//! Version: `0.1.0`
//! Contract: `specs/tools/vcf-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio` (internal, 0 external dependencies)
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_vcf_stats::{compute_vcf_stats, Config, Limits};
//!
//! let vcf: &[u8] = b"##fileformat=VCFv4.2\n\
//!                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
//!                    chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
//!                    chr1\t20\t.\tC\tA,CT\t40\tLowQual\t.\tGT\t1/2\n";
//! let stats = compute_vcf_stats(vcf, &Config::default(), &Limits::default())?;
//! assert_eq!(stats.sample_count, 1);
//! assert_eq!(stats.chrom_count, 1);
//! assert_eq!(stats.record_count, 2);
//! assert_eq!(stats.pass_count, 1);
//! assert_eq!(stats.snp_count, 2);
//! assert_eq!(stats.ts_count, 1);
//! assert_eq!(stats.tv_count, 1);
//! assert_eq!(stats.indel_count, 1);
//! assert_eq!(stats.multiallelic_count, 1);
//! # Ok::<(), moonwater_vcf_stats::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_vcfio::{Error as VcfIoError, Limits as VcfIoLimits, VcfReader, VcfRecord};

/// Scientific configuration for `moonwater.vcf-stats` (empty object `{}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {}

/// Execution limits (Constitution Articles 4 & 6). Bound memory and concurrency
/// without changing scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single VCF input line.
    pub max_line_bytes: usize,
    /// Maximum number of VCF data records processed.
    pub max_records: usize,
    /// Explicit worker thread count (`>= 1`). Default `1` uses the single-threaded fast path.
    pub threads: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = VcfIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = VcfIoLimits::DEFAULT_MAX_RECORDS;
    /// Default explicit worker thread count (single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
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
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}

/// Exact per-chromosome variant summary counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromStats {
    pub chrom: String,
    pub record_count: u64,
    pub pass_count: u64,
    pub snp_count: u64,
    pub ts_count: u64,
    pub tv_count: u64,
    pub indel_count: u64,
    pub mnp_count: u64,
    pub multiallelic_count: u64,
    pub other_count: u64,
}

impl ChromStats {
    fn new(chrom: String) -> Self {
        Self {
            chrom,
            record_count: 0,
            pass_count: 0,
            snp_count: 0,
            ts_count: 0,
            tv_count: 0,
            indel_count: 0,
            mnp_count: 0,
            multiallelic_count: 0,
            other_count: 0,
        }
    }
}

/// Exact genome-wide and per-chromosome VCF 4.x variant summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcfStats {
    pub sample_count: u64,
    pub chrom_count: u64,
    pub record_count: u64,
    pub pass_count: u64,
    pub snp_count: u64,
    pub ts_count: u64,
    pub tv_count: u64,
    pub indel_count: u64,
    pub mnp_count: u64,
    pub multiallelic_count: u64,
    pub other_count: u64,
    pub chromosomes: Vec<ChromStats>,
}

impl VcfStats {
    /// Derived transition-to-transversion ratio (`ts_count / tv_count`),
    /// or `None` when `tv_count == 0`.
    pub fn ti_tv_ratio(&self) -> Option<f64> {
        if self.tv_count == 0 {
            None
        } else {
            Some(self.ts_count as f64 / self.tv_count as f64)
        }
    }

    /// Derived fraction of records with `FILTER == "PASS"` (`pass_count / record_count`),
    /// or `None` when `record_count == 0`.
    pub fn pass_rate(&self) -> Option<f64> {
        if self.record_count == 0 {
            None
        } else {
            Some(self.pass_count as f64 / self.record_count as f64)
        }
    }

    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact integers only, no insignificant whitespace, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.chromosomes.len() * 192);
        let _ = write!(
            out,
            "{{\"chromCount\":{},\"chromosomes\":[",
            self.chrom_count
        );
        for (i, c) in self.chromosomes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"chrom\":");
            push_json_string(&mut out, &c.chrom);
            let _ = write!(
                out,
                ",\"indelCount\":{},\"mnpCount\":{},\"multiallelicCount\":{},\"otherCount\":{},\"passCount\":{},\"recordCount\":{},\"snpCount\":{},\"tsCount\":{},\"tvCount\":{}}}",
                c.indel_count,
                c.mnp_count,
                c.multiallelic_count,
                c.other_count,
                c.pass_count,
                c.record_count,
                c.snp_count,
                c.ts_count,
                c.tv_count,
            );
        }
        let _ = write!(
            out,
            "],\"indelCount\":{},\"mnpCount\":{},\"multiallelicCount\":{},\"otherCount\":{},\"passCount\":{},\"recordCount\":{},\"sampleCount\":{},\"snpCount\":{},\"tsCount\":{},\"tvCount\":{}}}",
            self.indel_count,
            self.mnp_count,
            self.multiallelic_count,
            self.other_count,
            self.pass_count,
            self.record_count,
            self.sample_count,
            self.snp_count,
            self.ts_count,
            self.tv_count,
        );
        out.into_bytes()
    }
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Structured error returned by `moonwater.vcf-stats`.
#[derive(Debug)]
pub enum Error {
    /// Malformed VCF 4.x input, compressed input, limit exceeded in `vcfio`, or I/O error.
    VcfIo(VcfIoError),
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Exact integer counter overflowed `u64`.
    Overflow,
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::VcfIo(err) => err.is_limit(),
            Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::VcfIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "variant counter overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::VcfIo(err) => Some(err),
            Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

impl From<VcfIoError> for Error {
    fn from(err: VcfIoError) -> Self {
        Error::VcfIo(err)
    }
}

#[inline]
fn inc(slot: &mut u64) -> Result<(), Error> {
    *slot = slot.checked_add(1).ok_or(Error::Overflow)?;
    Ok(())
}

#[inline]
fn is_acgt_allele(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|&b| matches!(b.to_ascii_uppercase(), b'A' | b'C' | b'G' | b'T'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlleleClass {
    SnpTs,
    SnpTv,
    Indel,
    Mnp,
    Other,
}

fn classify_allele(ref_bytes: &[u8], alt_bytes: &[u8]) -> AlleleClass {
    if !is_acgt_allele(ref_bytes) || !is_acgt_allele(alt_bytes) {
        return AlleleClass::Other;
    }
    if ref_bytes.len() == 1 && alt_bytes.len() == 1 {
        let r = ref_bytes[0].to_ascii_uppercase();
        let a = alt_bytes[0].to_ascii_uppercase();
        if r == a {
            return AlleleClass::Other;
        }
        return match (r, a) {
            (b'A', b'G') | (b'G', b'A') | (b'C', b'T') | (b'T', b'C') => AlleleClass::SnpTs,
            _ => AlleleClass::SnpTv,
        };
    }
    if ref_bytes.len() != alt_bytes.len() {
        return AlleleClass::Indel;
    }
    let equal_ignore_case = ref_bytes
        .iter()
        .zip(alt_bytes.iter())
        .all(|(&r, &a)| r.eq_ignore_ascii_case(&a));
    if equal_ignore_case {
        AlleleClass::Other
    } else {
        AlleleClass::Mnp
    }
}

#[inline]
#[cfg(not(target_arch = "wasm32"))]
fn add_checked(slot: &mut u64, delta: u64) -> Result<(), Error> {
    *slot = slot.checked_add(delta).ok_or(Error::Overflow)?;
    Ok(())
}

struct VcfStatsAccumulator {
    chrom_to_idx: HashMap<String, usize>,
    chroms: Vec<ChromStats>,
    record_count: u64,
    pass_count: u64,
    snp_count: u64,
    ts_count: u64,
    tv_count: u64,
    indel_count: u64,
    mnp_count: u64,
    multiallelic_count: u64,
    other_count: u64,
}

impl VcfStatsAccumulator {
    fn new() -> Self {
        Self {
            chrom_to_idx: HashMap::new(),
            chroms: Vec::new(),
            record_count: 0,
            pass_count: 0,
            snp_count: 0,
            ts_count: 0,
            tv_count: 0,
            indel_count: 0,
            mnp_count: 0,
            multiallelic_count: 0,
            other_count: 0,
        }
    }

    fn push_fields(
        &mut self,
        chrom: &str,
        ref_allele: &str,
        alt_raw: &str,
        is_pass: bool,
    ) -> Result<(), Error> {
        let chrom_idx = if let Some(&idx) = self.chrom_to_idx.get(chrom) {
            idx
        } else {
            let idx = self.chroms.len();
            let owned = chrom.to_owned();
            self.chrom_to_idx.insert(owned.clone(), idx);
            self.chroms.push(ChromStats::new(owned));
            idx
        };
        let cs = &mut self.chroms[chrom_idx];

        inc(&mut self.record_count)?;
        inc(&mut cs.record_count)?;

        if is_pass {
            inc(&mut self.pass_count)?;
            inc(&mut cs.pass_count)?;
        }

        if alt_raw == "." {
            inc(&mut self.other_count)?;
            inc(&mut cs.other_count)?;
            return Ok(());
        }

        let ref_bytes = ref_allele.as_bytes();
        let mut allele_count: usize = 0;
        for alt in alt_raw.split(',') {
            allele_count += 1;
            match classify_allele(ref_bytes, alt.as_bytes()) {
                AlleleClass::SnpTs => {
                    inc(&mut self.snp_count)?;
                    inc(&mut cs.snp_count)?;
                    inc(&mut self.ts_count)?;
                    inc(&mut cs.ts_count)?;
                }
                AlleleClass::SnpTv => {
                    inc(&mut self.snp_count)?;
                    inc(&mut cs.snp_count)?;
                    inc(&mut self.tv_count)?;
                    inc(&mut cs.tv_count)?;
                }
                AlleleClass::Indel => {
                    inc(&mut self.indel_count)?;
                    inc(&mut cs.indel_count)?;
                }
                AlleleClass::Mnp => {
                    inc(&mut self.mnp_count)?;
                    inc(&mut cs.mnp_count)?;
                }
                AlleleClass::Other => {
                    inc(&mut self.other_count)?;
                    inc(&mut cs.other_count)?;
                }
            }
        }

        if allele_count > 1 {
            inc(&mut self.multiallelic_count)?;
            inc(&mut cs.multiallelic_count)?;
        }

        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn merge_from(&mut self, other: VcfStatsAccumulator) -> Result<(), Error> {
        add_checked(&mut self.record_count, other.record_count)?;
        add_checked(&mut self.pass_count, other.pass_count)?;
        add_checked(&mut self.snp_count, other.snp_count)?;
        add_checked(&mut self.ts_count, other.ts_count)?;
        add_checked(&mut self.tv_count, other.tv_count)?;
        add_checked(&mut self.indel_count, other.indel_count)?;
        add_checked(&mut self.mnp_count, other.mnp_count)?;
        add_checked(&mut self.multiallelic_count, other.multiallelic_count)?;
        add_checked(&mut self.other_count, other.other_count)?;

        for ocs in other.chroms {
            if let Some(&idx) = self.chrom_to_idx.get(ocs.chrom.as_str()) {
                let cs = &mut self.chroms[idx];
                add_checked(&mut cs.record_count, ocs.record_count)?;
                add_checked(&mut cs.pass_count, ocs.pass_count)?;
                add_checked(&mut cs.snp_count, ocs.snp_count)?;
                add_checked(&mut cs.ts_count, ocs.ts_count)?;
                add_checked(&mut cs.tv_count, ocs.tv_count)?;
                add_checked(&mut cs.indel_count, ocs.indel_count)?;
                add_checked(&mut cs.mnp_count, ocs.mnp_count)?;
                add_checked(&mut cs.multiallelic_count, ocs.multiallelic_count)?;
                add_checked(&mut cs.other_count, ocs.other_count)?;
            } else {
                let idx = self.chroms.len();
                self.chrom_to_idx.insert(ocs.chrom.clone(), idx);
                self.chroms.push(ocs);
            }
        }

        Ok(())
    }

    fn finish(mut self, sample_count: u64) -> VcfStats {
        // Sort chromosomes by exact ASCII lexicographical order.
        self.chroms
            .sort_unstable_by(|a, b| a.chrom.as_bytes().cmp(b.chrom.as_bytes()));

        VcfStats {
            sample_count,
            chrom_count: self.chroms.len() as u64,
            record_count: self.record_count,
            pass_count: self.pass_count,
            snp_count: self.snp_count,
            ts_count: self.ts_count,
            tv_count: self.tv_count,
            indel_count: self.indel_count,
            mnp_count: self.mnp_count,
            multiallelic_count: self.multiallelic_count,
            other_count: self.other_count,
            chromosomes: self.chroms,
        }
    }
}

/// Target input VCF bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_MAX_RECORDS: usize = 16_384;

#[cfg(not(target_arch = "wasm32"))]
struct VcfStatsBatch {
    first_record: u64,
    source_bytes: usize,
    chroms: String,
    chrom_ends: Vec<usize>,
    refs: String,
    ref_ends: Vec<usize>,
    alts: String,
    alt_ends: Vec<usize>,
    is_pass: Vec<bool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl VcfStatsBatch {
    fn new() -> Self {
        Self {
            first_record: 0,
            source_bytes: 0,
            chroms: String::with_capacity(32 * 1024),
            chrom_ends: Vec::with_capacity(4096),
            refs: String::with_capacity(32 * 1024),
            ref_ends: Vec::with_capacity(4096),
            alts: String::with_capacity(32 * 1024),
            alt_ends: Vec::with_capacity(4096),
            is_pass: Vec::with_capacity(4096),
        }
    }

    fn reset(&mut self, first_record: u64) {
        self.first_record = first_record;
        self.source_bytes = 0;
        self.chroms.clear();
        self.chrom_ends.clear();
        self.refs.clear();
        self.ref_ends.clear();
        self.alts.clear();
        self.alt_ends.clear();
        self.is_pass.clear();
    }

    fn push(&mut self, record: &VcfRecord, line_bytes: usize) {
        self.chroms.push_str(&record.chrom);
        self.chrom_ends.push(self.chroms.len());
        self.refs.push_str(&record.ref_allele);
        self.ref_ends.push(self.refs.len());
        self.alts.push_str(&record.alt_raw);
        self.alt_ends.push(self.alts.len());
        self.is_pass.push(record.is_pass());
        self.source_bytes = self.source_bytes.saturating_add(line_bytes.max(1));
    }

    fn is_empty(&self) -> bool {
        self.is_pass.is_empty()
    }

    fn is_full(&self) -> bool {
        self.source_bytes >= PARALLEL_BATCH_TARGET_BYTES
            || self.is_pass.len() >= PARALLEL_BATCH_MAX_RECORDS
    }
}

/// Deterministic parallel VCF stats reducer (`Limits::threads > 1`, ADR-0006 Pattern 1).
///
/// The calling thread owns `reader` (no `Send` bound required), validates the
/// VCF header, and streams validated record fields in flat recycled batches over
/// a bounded `sync_channel(2 * threads)`. Workers accumulate into thread-local
/// chromosome maps without lock contention and merge deterministically at EOF.
#[cfg(not(target_arch = "wasm32"))]
fn compute_vcf_stats_parallel<R: BufRead>(reader: R, limits: &Limits) -> Result<VcfStats, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    let sample_count = vcf_reader.header().sample_count as u64;

    let threads = limits.threads;
    let channel_cap = threads.saturating_mul(2).max(2);
    let (work_tx, work_rx) = mpsc::sync_channel::<VcfStatsBatch>(channel_cap);
    let work_rx = Arc::new(Mutex::new(work_rx));
    let (recycle_tx, recycle_rx) =
        mpsc::sync_channel::<VcfStatsBatch>(channel_cap.saturating_add(threads));
    let earliest_error = Arc::new(AtomicU64::new(u64::MAX));

    let (reader_err, mut worker_results) = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error);
            handles.push(scope.spawn(move || {
                let mut acc = VcfStatsAccumulator::new();
                let mut first_err: Option<(u64, Error)> = None;

                loop {
                    let batch = {
                        let guard = rx.lock().expect("vcf-stats work queue poisoned");
                        guard.recv()
                    };
                    let Ok(batch) = batch else {
                        break;
                    };

                    if batch.first_record >= err_fence.load(Ordering::Acquire) {
                        let _ = rec_tx.try_send(batch);
                        break;
                    }

                    let mut c_start = 0usize;
                    let mut r_start = 0usize;
                    let mut a_start = 0usize;
                    let mut hit_err = false;
                    for (offset, &is_pass) in batch.is_pass.iter().enumerate() {
                        let record_idx = batch.first_record + offset as u64;
                        if record_idx >= err_fence.load(Ordering::Acquire) {
                            hit_err = true;
                            break;
                        }
                        let c_end = batch.chrom_ends[offset];
                        let r_end = batch.ref_ends[offset];
                        let a_end = batch.alt_ends[offset];
                        let chrom = &batch.chroms[c_start..c_end];
                        let ref_allele = &batch.refs[r_start..r_end];
                        let alt_raw = &batch.alts[a_start..a_end];
                        c_start = c_end;
                        r_start = r_end;
                        a_start = a_end;

                        if let Err(err) = acc.push_fields(chrom, ref_allele, alt_raw, is_pass) {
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

        // Drop coordinator's worker-side handles immediately so early worker exit unblocks `send`.
        drop(work_rx);
        drop(recycle_tx);

        let take_batch = |first_record: u64| -> VcfStatsBatch {
            let mut b = recycle_rx
                .try_recv()
                .unwrap_or_else(|_| VcfStatsBatch::new());
            b.reset(first_record);
            b
        };

        let mut reader_err: Option<(u64, Error)> = None;
        let mut next_record: u64 = 0;
        let mut batch = take_batch(0);
        let mut record = VcfRecord::default();

        loop {
            if next_record >= earliest_error.load(Ordering::Acquire) {
                break;
            }
            match vcf_reader.read_record(&mut record) {
                Ok(true) => {
                    let line_bytes = vcf_reader.last_line().len().saturating_add(1);
                    batch.push(&record, line_bytes);
                    next_record += 1;
                    if batch.is_full() {
                        let filled = std::mem::replace(&mut batch, take_batch(next_record));
                        if work_tx.send(filled).is_err() {
                            break;
                        }
                    }
                }
                Ok(false) => {
                    if !batch.is_empty()
                        && batch.first_record < earliest_error.load(Ordering::Acquire)
                    {
                        let _ = work_tx.send(batch);
                    }
                    break;
                }
                Err(vcf_err) => {
                    if !batch.is_empty()
                        && batch.first_record < earliest_error.load(Ordering::Acquire)
                    {
                        let _ = work_tx.send(batch);
                    }
                    earliest_error.fetch_min(next_record, Ordering::AcqRel);
                    reader_err = Some((next_record, Error::VcfIo(vcf_err)));
                    break;
                }
            }
        }

        drop(work_tx);

        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            results.push(handle.join().expect("vcf-stats worker thread panicked"));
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
        .max_by_key(|(_, (acc, _))| acc.chroms.len())
        .map(|(i, _)| i)
        .unwrap_or(0);
    let (mut merged, _) = worker_results.swap_remove(largest_idx);
    for (other, _) in worker_results {
        merged.merge_from(other)?;
    }

    Ok(merged.finish(sample_count))
}

/// Compute exact genome-wide and per-chromosome summary statistics over plain-text VCF 4.x input.
///
/// Time: `O(B + C log C)` where `B` = input bytes and `C` = distinct chromosomes.
/// Space: `O(L_max + C)` where `L_max` = maximum line bytes and `C` = distinct chromosomes.
pub fn compute_vcf_stats<R: BufRead>(
    reader: R,
    _config: &Config,
    limits: &Limits,
) -> Result<VcfStats, Error> {
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return compute_vcf_stats_parallel(reader, limits);
    }

    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    let sample_count = vcf_reader.header().sample_count as u64;
    let mut record = VcfRecord::default();
    let mut acc = VcfStatsAccumulator::new();

    while vcf_reader.read_record(&mut record)? {
        acc.push_fields(
            &record.chrom,
            &record.ref_allele,
            &record.alt_raw,
            record.is_pass(),
        )?;
    }

    Ok(acc.finish(sample_count))
}

/// Parse scientific configuration JSON for `moonwater.vcf-stats` v0.1.0.
///
/// Accepts strictly the empty JSON object `{}` (with optional JSON whitespace)
/// and rejects unknown keys, non-object JSON, invalid UTF-8, or trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let trimmed = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(Error::InvalidConfig(
            "config must be an empty JSON object `{}`".to_string(),
        ));
    };
    if inner
        .trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        .is_empty()
    {
        Ok(Config {})
    } else {
        Err(Error::InvalidConfig(
            "moonwater.vcf-stats accepts no configuration fields; expected `{}`".to_string(),
        ))
    }
}
