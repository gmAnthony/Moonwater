//! Moonwater Microtool: `moonwater.vcf-to-bcf`
//! Version: `1.0.0`
//! Contract: `specs/tools/vcf-to-bcf-v1.md` (VCF 4.x -> GA4GH BCFv2.2 BGZF, ADR-0019 Phase 2C)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter (`released`; `scientificValidation: "not-provided"`).
//! Reuses `moonwater-bcfio` and `moonwater-bamio::BgzfWriter` (ADR-0004 pure-Rust
//! `flate2`/`miniz_oxide`/`crc32fast`, 0 new external crates, 0 C dependencies,
//! `#![forbid(unsafe_code)]`).
//!
//! Provenance notice: This file is designed to be inspected and copied directly
//! into your own codebase. If you modify this file, update its provenance
//! identifiers—upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};

use moonwater_bcfio::{
    encode_vcf_fields_to_record_with_scratch, BcfCodecScratch, BcfError, BcfHeader, BcfRecordBuf,
    BcfWriter, DEFAULT_COMPRESSION_LEVEL, DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_RECORDS,
    DEFAULT_THREADS, MAX_COMPRESSION_LEVEL,
};

pub use moonwater_bcfio::BGZF_EOF_BLOCK;

/// Default per-line byte limit for plain-text VCF input (1 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;

/// Scientific/format configuration for `moonwater.vcf-to-bcf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// DEFLATE compression level (`0..=9`, default `6`).
    pub compression_level: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            compression_level: DEFAULT_COMPRESSION_LEVEL,
        }
    }
}

/// Defensive execution limits for `moonwater.vcf-to-bcf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum byte length allowed for a single plain-text VCF input line.
    pub max_line_bytes: usize,
    /// Maximum total header text bytes before `#CHROM`.
    pub max_header_bytes: usize,
    /// Maximum number of variant records permitted.
    pub max_records: u64,
    /// Explicit worker thread count (`>= 1`) for parallel BGZF block compression on native.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_header_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_records: DEFAULT_MAX_RECORDS,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Limits {
    pub const fn new(max_line_bytes: usize, max_records: u64) -> Self {
        Self {
            max_line_bytes,
            max_header_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_records,
            threads: DEFAULT_THREADS,
        }
    }

    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = if threads == 0 { 1 } else { threads };
        self
    }
}

/// Summary counters returned by [`convert_reader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvertStats {
    pub records_converted: u64,
}

/// Structured error type for `moonwater.vcf-to-bcf`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    CompressedInput { format: &'static str },
    InvalidUtf8 { line: u64, detail: String },
    LineTooLong { line: u64, limit: usize },
    Bcf(BcfError),
    Io(io::Error),
}

impl Error {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::CompressedInput { .. } => "compressed_input",
            Error::InvalidUtf8 { .. } => "invalid_utf8",
            Error::LineTooLong { .. } => "line_too_long",
            Error::Bcf(err) => err.kind_name(),
            Error::Io(_) => "io_error",
        }
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Error::LineTooLong { .. } => true,
            Error::Bcf(err) => err.is_limit(),
            _ => false,
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) | Error::CompressedInput { .. } | Error::InvalidUtf8 { .. } => {
                2
            }
            Error::LineTooLong { .. } | Error::Io(_) => 1,
            Error::Bcf(err) => err.exit_code(),
        }
    }

    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::Bcf(err) => err.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::CompressedInput { format } => write!(
                f,
                "compressed input detected ({format}); moonwater.vcf-to-bcf requires plain-text VCF 4.x (decompress first with moonwater.gzip-decompress)"
            ),
            Error::InvalidUtf8 { line, detail } => {
                write!(f, "invalid UTF-8 on VCF line {line}: {detail}")
            }
            Error::LineTooLong { line, limit } => {
                write!(f, "VCF line {line} exceeds max_line_bytes ({limit})")
            }
            Error::Bcf(err) => fmt::Display::fmt(err, f),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Bcf(err) => Some(err),
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<BcfError> for Error {
    fn from(err: BcfError) -> Self {
        Error::Bcf(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

fn detect_compressed_magic(prefix: &[u8]) -> Option<&'static str> {
    if prefix.len() >= 2 && prefix[0] == 0x1f && prefix[1] == 0x8b {
        return Some("gzip/BGZF");
    }
    if prefix.len() >= 3 && prefix[0] == b'B' && prefix[1] == b'Z' && prefix[2] == b'h' {
        return Some("bzip2");
    }
    if prefix.len() >= 6 && prefix[..6] == [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00] {
        return Some("xz");
    }
    if prefix.len() >= 4 && prefix[..4] == [0x28, 0xb5, 0x2f, 0xfd] {
        return Some("zstd");
    }
    None
}

#[inline]
fn parse_ascii_u64(s: &str) -> Option<u64> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return None;
    }
    // Up to 18 ASCII digits never overflow u64 (10^18 - 1 < u64::MAX).
    if len <= 18 {
        let mut acc = 0u64;
        for &b in bytes {
            let d = b.wrapping_sub(b'0');
            if d > 9 {
                return s.parse::<u64>().ok();
            }
            acc = acc * 10 + u64::from(d);
        }
        return Some(acc);
    }
    s.parse::<u64>().ok()
}

#[inline]
fn strip_line_ending(line: &str) -> &str {
    let no_nl = line.strip_suffix('\n').unwrap_or(line);
    no_nl.strip_suffix('\r').unwrap_or(no_nl)
}

fn encode_vcf_data_line_with_scratch(
    header: &BcfHeader,
    line: &str,
    record_index: u64,
    rec_buf: &mut BcfRecordBuf,
    scratch: &mut BcfCodecScratch,
) -> Result<(), Error> {
    let mut stack_cols: [&str; 25] = [""; 25];
    let mut spill_cols: Vec<&str> = Vec::new();
    let mut n_cols = 0usize;
    let mut spilled = false;
    for part in line.split('\t') {
        if !spilled {
            if n_cols < stack_cols.len() {
                stack_cols[n_cols] = part;
            } else {
                spill_cols.reserve(n_cols + 8);
                spill_cols.extend_from_slice(&stack_cols[..n_cols]);
                spill_cols.push(part);
                spilled = true;
            }
        } else {
            spill_cols.push(part);
        }
        n_cols += 1;
    }
    let cols: &[&str] = if spilled {
        spill_cols.as_slice()
    } else {
        &stack_cols[..n_cols]
    };
    if cols.len() < 8 {
        return Err(Error::Bcf(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "expected at least 8 tab-separated VCF columns, found {}",
                cols.len()
            ),
        }));
    }
    let pos1: u64 = parse_ascii_u64(cols[1]).ok_or_else(|| {
        Error::Bcf(BcfError::InvalidRecord {
            record_index,
            detail: "invalid VCF POS integer".to_string(),
        })
    })?;
    let (format_raw, samples_raw) = if cols.len() == 8 {
        (None, &[][..])
    } else if cols.len() == 9 {
        return Err(Error::Bcf(BcfError::InvalidRecord {
            record_index,
            detail: "VCF record has 9 columns (FORMAT present without any sample values)"
                .to_string(),
        }));
    } else {
        (Some(cols[8]), &cols[9..])
    };

    encode_vcf_fields_to_record_with_scratch(
        header,
        record_index,
        cols[0],
        pos1,
        cols[2],
        cols[3],
        cols[4],
        cols[5],
        cols[6],
        cols[7],
        format_raw,
        samples_raw,
        rec_buf,
        scratch,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_vcf_data_line_bytes<W: Write>(
    raw_line: &[u8],
    header: &BcfHeader,
    bcf_writer: &mut BcfWriter<W>,
    line_no: &mut u64,
    records: &mut u64,
    max_records: u64,
    rec_buf: &mut BcfRecordBuf,
    scratch: &mut BcfCodecScratch,
) -> Result<(), Error> {
    *line_no += 1;
    let line_str = std::str::from_utf8(raw_line).map_err(|e| Error::InvalidUtf8 {
        line: *line_no,
        detail: e.to_string(),
    })?;
    let clean = strip_line_ending(line_str);
    if clean.is_empty() {
        return Ok(());
    }
    *records += 1;
    if *records > max_records {
        return Err(Error::Bcf(BcfError::LimitExceeded {
            detail: format!("VCF record count exceeded max_records ({max_records})"),
        }));
    }
    encode_vcf_data_line_with_scratch(header, clean, *records, rec_buf, scratch)?;
    bcf_writer.write_record(rec_buf)?;
    Ok(())
}

/// Stream a plain-text VCF 4.x reader into a deterministic BGZF GA4GH BCFv2.2 writer.
pub fn convert_reader<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<ConvertStats, Error> {
    if config.compression_level > MAX_COMPRESSION_LEVEL {
        return Err(Error::InvalidConfig(format!(
            "compressionLevel {} exceeds maximum {MAX_COMPRESSION_LEVEL}",
            config.compression_level
        )));
    }

    let mut br = BufReader::with_capacity(256 * 1024, reader);
    let mut header_text = String::new();
    let mut line_buf = Vec::with_capacity(1024);
    let mut line_no = 0u64;
    let mut checked_magic = false;
    let mut header_opt: Option<BcfHeader> = None;

    // 1. Read header lines up to `#CHROM\t...`
    loop {
        line_buf.clear();
        let n = read_bounded_line(&mut br, &mut line_buf, limits.max_line_bytes, line_no + 1)?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if !checked_magic {
            checked_magic = true;
            if let Some(fmt) = detect_compressed_magic(&line_buf) {
                return Err(Error::CompressedInput { format: fmt });
            }
        }
        let line_str = std::str::from_utf8(&line_buf).map_err(|e| Error::InvalidUtf8 {
            line: line_no,
            detail: e.to_string(),
        })?;
        let clean = strip_line_ending(line_str);
        if clean.is_empty() {
            continue;
        }
        if clean.starts_with('#') {
            if header_text.len().saturating_add(clean.len() + 1) > limits.max_header_bytes {
                return Err(Error::Bcf(BcfError::LimitExceeded {
                    detail: format!(
                        "VCF header exceeds max_header_bytes ({})",
                        limits.max_header_bytes
                    ),
                }));
            }
            header_text.push_str(clean);
            header_text.push('\n');
            if clean.starts_with("#CHROM\t") {
                header_opt = Some(BcfHeader::parse(&header_text)?);
                break;
            }
        } else {
            return Err(Error::Bcf(BcfError::InvalidHeader {
                detail: format!("encountered variant data on line {line_no} before #CHROM header"),
            }));
        }
    }

    let header = header_opt.ok_or_else(|| {
        Error::Bcf(BcfError::InvalidHeader {
            detail: "missing #CHROM header line in VCF input".to_string(),
        })
    })?;

    let mut bcf_writer =
        BcfWriter::with_threads(writer, &header, config.compression_level, limits.threads)?;

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        let records =
            convert_data_lines_parallel(&mut br, &header, &mut bcf_writer, line_no, limits)?;
        bcf_writer.finish()?;
        return Ok(ConvertStats {
            records_converted: records,
        });
    }

    let mut rec_buf = BcfRecordBuf::default();
    let mut scratch = BcfCodecScratch::new();
    let mut records = 0u64;

    loop {
        let consumed = {
            let avail = br.fill_buf()?;
            if avail.is_empty() {
                break;
            }
            let mut cursor = 0usize;
            while let Some(rel_nl) = avail[cursor..].iter().position(|&b| b == b'\n') {
                let take = rel_nl + 1;
                if take > limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        line: line_no + 1,
                        limit: limits.max_line_bytes,
                    });
                }
                let raw_line = &avail[cursor..cursor + take];
                process_vcf_data_line_bytes(
                    raw_line,
                    &header,
                    &mut bcf_writer,
                    &mut line_no,
                    &mut records,
                    limits.max_records,
                    &mut rec_buf,
                    &mut scratch,
                )?;
                cursor += take;
            }
            cursor
        };

        if consumed > 0 {
            br.consume(consumed);
            continue;
        }

        // Line spans across BufReader capacity or reaches EOF without trailing '\n'.
        line_buf.clear();
        let n = read_bounded_line(&mut br, &mut line_buf, limits.max_line_bytes, line_no + 1)?;
        if n == 0 {
            break;
        }
        process_vcf_data_line_bytes(
            &line_buf,
            &header,
            &mut bcf_writer,
            &mut line_no,
            &mut records,
            limits.max_records,
            &mut rec_buf,
            &mut scratch,
        )?;
    }

    bcf_writer.finish()?;
    Ok(ConvertStats {
        records_converted: records,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn convert_data_lines_parallel<R: BufRead, W: Write>(
    br: &mut R,
    header: &BcfHeader,
    bcf_writer: &mut BcfWriter<W>,
    mut line_no: u64,
    limits: Limits,
) -> Result<u64, Error> {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    const BATCH_TARGET_BYTES: usize = 256 * 1024;
    const BATCH_MAX_LINES: usize = 1024;

    struct EncodeJob {
        batch_id: u64,
        raw: Vec<u8>,
        spans: Vec<(usize, usize, u64, u64)>, // (start, end, line_no, record_index)
        out: Vec<u8>,
    }

    struct EncodeDone {
        batch_id: u64,
        raw: Vec<u8>,
        spans: Vec<(usize, usize, u64, u64)>,
        result: Result<Vec<u8>, Error>,
    }

    let max_in_flight = limits.threads.saturating_mul(2).max(2);
    let earliest_err = AtomicU64::new(u64::MAX);

    std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<EncodeJob>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) = mpsc::sync_channel::<EncodeDone>(max_in_flight);

        let mut handles = Vec::with_capacity(limits.threads);
        for _ in 0..limits.threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            let err_fence = &earliest_err;
            handles.push(scope.spawn(move || {
                let mut rec_buf = BcfRecordBuf::default();
                let mut scratch = BcfCodecScratch::new();
                loop {
                    let job = {
                        let guard = rx.lock().expect("vcf-to-bcf work queue poisoned");
                        guard.recv()
                    };
                    let Ok(mut job) = job else {
                        break;
                    };
                    job.out.clear();
                    let mut res: Result<(), Error> = Ok(());
                    for &(start, end, lno, rec_idx) in &job.spans {
                        if lno >= err_fence.load(Ordering::Relaxed) {
                            break;
                        }
                        let line_bytes = &job.raw[start..end];
                        let line_str = match std::str::from_utf8(line_bytes) {
                            Ok(s) => s,
                            Err(e) => {
                                err_fence.fetch_min(lno, Ordering::Relaxed);
                                res = Err(Error::InvalidUtf8 {
                                    line: lno,
                                    detail: e.to_string(),
                                });
                                break;
                            }
                        };
                        let clean = strip_line_ending(line_str);
                        if let Err(e) = encode_vcf_data_line_with_scratch(
                            header,
                            clean,
                            rec_idx,
                            &mut rec_buf,
                            &mut scratch,
                        ) {
                            err_fence.fetch_min(lno, Ordering::Relaxed);
                            res = Err(e);
                            break;
                        }
                        let l_shared = match u32::try_from(rec_buf.shared.len()) {
                            Ok(v) => v,
                            Err(_) => {
                                err_fence.fetch_min(lno, Ordering::Relaxed);
                                res = Err(Error::Bcf(BcfError::LimitExceeded {
                                    detail: "BCF shared section length exceeds u32::MAX"
                                        .to_string(),
                                }));
                                break;
                            }
                        };
                        let l_indiv = match u32::try_from(rec_buf.indiv.len()) {
                            Ok(v) => v,
                            Err(_) => {
                                err_fence.fetch_min(lno, Ordering::Relaxed);
                                res = Err(Error::Bcf(BcfError::LimitExceeded {
                                    detail: "BCF individual section length exceeds u32::MAX"
                                        .to_string(),
                                }));
                                break;
                            }
                        };
                        job.out.extend_from_slice(&l_shared.to_le_bytes());
                        job.out.extend_from_slice(&l_indiv.to_le_bytes());
                        job.out.extend_from_slice(&rec_buf.shared);
                        job.out.extend_from_slice(&rec_buf.indiv);
                    }
                    let msg = EncodeDone {
                        batch_id: job.batch_id,
                        raw: job.raw,
                        spans: job.spans,
                        result: res.map(|()| job.out),
                    };
                    if tx.send(msg).is_err() {
                        break;
                    }
                }
            }));
        }
        drop(work_rx);
        drop(out_tx);

        let mut work_tx = Some(work_tx);
        let mut next_submit_id: u64 = 0;
        let mut next_write_id: u64 = 0;
        let mut in_flight: usize = 0;
        let mut records: u64 = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder: BTreeMap<u64, Result<Vec<u8>, Error>> = BTreeMap::new();
        let mut free_raw: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);
        let mut free_spans: Vec<Vec<(usize, usize, u64, u64)>> = Vec::with_capacity(max_in_flight);
        let mut free_out: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);

        let loop_res: Result<u64, Error> = loop {
            while let Ok(msg) = out_rx.try_recv() {
                in_flight -= 1;
                if free_raw.len() < max_in_flight {
                    free_raw.push(msg.raw);
                }
                if free_spans.len() < max_in_flight {
                    free_spans.push(msg.spans);
                }
                reorder.insert(msg.batch_id, msg.result);
            }

            let mut flush_err: Option<Error> = None;
            while let Some(outcome) = reorder.remove(&next_write_id) {
                next_write_id += 1;
                match outcome {
                    Ok(bytes) => {
                        let wres = bcf_writer.write_raw_records(&bytes);
                        if free_out.len() < max_in_flight {
                            free_out.push(bytes);
                        }
                        if let Err(e) = wres {
                            flush_err = Some(Error::Bcf(e));
                            break;
                        }
                    }
                    Err(e) => {
                        flush_err = Some(e);
                        break;
                    }
                }
            }
            if let Some(err) = flush_err {
                break Err(err);
            }

            if reader_done && next_write_id == next_submit_id {
                if let Some(err) = reader_err.take() {
                    break Err(err);
                }
                break Ok(records);
            }

            if !reader_done && (line_no + 1) >= earliest_err.load(Ordering::Relaxed) {
                reader_done = true;
                work_tx = None;
                continue;
            }

            if !reader_done && (in_flight + reorder.len()) < max_in_flight {
                let mut raw = free_raw
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(BATCH_TARGET_BYTES + 4096));
                raw.clear();
                let mut spans = free_spans
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(BATCH_MAX_LINES));
                spans.clear();
                let mut hit_eof = false;
                let mut read_fail: Option<Error> = None;

                while spans.len() < BATCH_MAX_LINES && raw.len() < BATCH_TARGET_BYTES {
                    let start = raw.len();
                    match read_bounded_line(br, &mut raw, limits.max_line_bytes, line_no + 1) {
                        Ok(0) => {
                            hit_eof = true;
                            break;
                        }
                        Ok(_) => {
                            line_no += 1;
                            let end = raw.len();
                            let slice = &raw[start..end];
                            // Skip empty/CRLF-only lines identically to single-threaded path.
                            let trimmed = slice
                                .strip_suffix(b"\n")
                                .unwrap_or(slice)
                                .strip_suffix(b"\r")
                                .unwrap_or_else(|| slice.strip_suffix(b"\n").unwrap_or(slice));
                            if trimmed.is_empty() {
                                raw.truncate(start);
                                continue;
                            }
                            records += 1;
                            if records > limits.max_records {
                                read_fail = Some(Error::Bcf(BcfError::LimitExceeded {
                                    detail: format!(
                                        "VCF record count exceeded max_records ({})",
                                        limits.max_records
                                    ),
                                }));
                                break;
                            }
                            spans.push((start, end, line_no, records));
                        }
                        Err(e) => {
                            read_fail = Some(e);
                            break;
                        }
                    }
                }

                if !spans.is_empty() {
                    let out = free_out
                        .pop()
                        .unwrap_or_else(|| Vec::with_capacity(raw.len()));
                    let job = EncodeJob {
                        batch_id: next_submit_id,
                        raw,
                        spans,
                        out,
                    };
                    if let Some(tx) = work_tx.as_ref() {
                        if tx.send(job).is_ok() {
                            next_submit_id += 1;
                            in_flight += 1;
                        }
                    }
                }
                if let Some(err) = read_fail {
                    reader_err = Some(err);
                    reader_done = true;
                    work_tx = None;
                } else if hit_eof {
                    reader_done = true;
                    work_tx = None;
                }
                continue;
            }

            if in_flight > 0 {
                match out_rx.recv() {
                    Ok(msg) => {
                        in_flight -= 1;
                        if free_raw.len() < max_in_flight {
                            free_raw.push(msg.raw);
                        }
                        if free_spans.len() < max_in_flight {
                            free_spans.push(msg.spans);
                        }
                        reorder.insert(msg.batch_id, msg.result);
                    }
                    Err(_) => break Err(Error::Io(io::Error::other("worker pool exited"))),
                }
            }
        };

        drop(work_tx);
        drop(out_rx);
        for h in handles {
            let _ = h.join();
        }
        loop_res
    })
}

/// Convert an in-memory plain-text VCF 4.x slice into deterministic BGZF BCFv2.2 bytes.
pub fn convert_to_vec(input: &[u8], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    convert_reader(input, &mut out, config, limits)?;
    Ok(out)
}

fn read_bounded_line<R: BufRead>(
    br: &mut R,
    dst: &mut Vec<u8>,
    max_line_bytes: usize,
    line_no: u64,
) -> Result<usize, Error> {
    let mut total = 0usize;
    loop {
        let avail = br.fill_buf()?;
        if avail.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total.saturating_add(take) > max_line_bytes {
                return Err(Error::LineTooLong {
                    line: line_no,
                    limit: max_line_bytes,
                });
            }
            dst.extend_from_slice(&avail[..take]);
            br.consume(take);
            total += take;
            return Ok(total);
        }
        let take = avail.len();
        if total.saturating_add(take) > max_line_bytes {
            return Err(Error::LineTooLong {
                line: line_no,
                limit: max_line_bytes,
            });
        }
        dst.extend_from_slice(avail);
        br.consume(take);
        total += take;
    }
}

/// Push-based incremental plain-text VCF 4.x -> BGZF BCFv2.2 stream (`moonwater-stream-v1`).
pub struct VcfToBcfStream {
    config: Config,
    limits: Limits,
    magic_buf: Vec<u8>,
    magic_checked: bool,
    pending_line: Vec<u8>,
    line_no: u64,
    header_text: String,
    header: Option<BcfHeader>,
    writer: Option<BcfWriter<Vec<u8>>>,
    rec_buf: BcfRecordBuf,
    scratch: BcfCodecScratch,
    records: u64,
}

impl VcfToBcfStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        if config.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} exceeds maximum {MAX_COMPRESSION_LEVEL}",
                config.compression_level
            )));
        }
        Ok(Self {
            config,
            limits,
            magic_buf: Vec::with_capacity(6),
            magic_checked: false,
            pending_line: Vec::with_capacity(1024),
            line_no: 0,
            header_text: String::new(),
            header: None,
            writer: None,
            rec_buf: BcfRecordBuf::default(),
            scratch: BcfCodecScratch::new(),
            records: 0,
        })
    }

    /// Push plain-text VCF bytes and append any completed BGZF BCF blocks into `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if chunk.is_empty() {
            return Ok(());
        }

        if !self.magic_checked {
            let need = 6 - self.magic_buf.len();
            let take = need.min(chunk.len());
            self.magic_buf.extend_from_slice(&chunk[..take]);
            if let Some(fmt) = detect_compressed_magic(&self.magic_buf) {
                return Err(Error::CompressedInput { format: fmt });
            }
            if self.magic_buf.len() == 6 {
                self.magic_checked = true;
            }
        }

        let mut start = 0usize;
        while let Some(rel_nl) = chunk[start..].iter().position(|&b| b == b'\n') {
            let nl_end = start + rel_nl + 1;
            let seg = &chunk[start..nl_end];
            if self.pending_line.is_empty() {
                if seg.len() > self.limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        line: self.line_no + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                self.process_line_bytes(seg, out)?;
            } else {
                if self.pending_line.len().saturating_add(seg.len()) > self.limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        line: self.line_no + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                self.pending_line.extend_from_slice(seg);
                let pending = std::mem::take(&mut self.pending_line);
                let res = self.process_line_bytes(&pending, out);
                self.pending_line = pending;
                self.pending_line.clear();
                res?;
            }
            start = nl_end;
        }

        if start < chunk.len() {
            let rem = &chunk[start..];
            if self.pending_line.len().saturating_add(rem.len()) > self.limits.max_line_bytes {
                return Err(Error::LineTooLong {
                    line: self.line_no + 1,
                    limit: self.limits.max_line_bytes,
                });
            }
            self.pending_line.extend_from_slice(rem);
        }

        Ok(())
    }

    /// Finalize the VCF stream, emit remaining BGZF blocks + canonical EOF block into `out`.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if !self.magic_checked {
            if let Some(fmt) = detect_compressed_magic(&self.magic_buf) {
                return Err(Error::CompressedInput { format: fmt });
            }
        }
        if !self.pending_line.is_empty() {
            let pending = std::mem::take(&mut self.pending_line);
            let res = self.process_line_bytes(&pending, out);
            self.pending_line = pending;
            self.pending_line.clear();
            res?;
        }
        let writer = self.writer.take().ok_or_else(|| {
            Error::Bcf(BcfError::InvalidHeader {
                detail: "missing #CHROM header line in VCF input".to_string(),
            })
        })?;
        let final_bytes = writer.finish()?;
        out.extend_from_slice(&final_bytes);
        Ok(())
    }

    fn process_line_bytes(&mut self, raw_line: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        self.line_no += 1;
        let line_str = std::str::from_utf8(raw_line).map_err(|e| Error::InvalidUtf8 {
            line: self.line_no,
            detail: e.to_string(),
        })?;
        let clean = strip_line_ending(line_str);
        if clean.is_empty() {
            return Ok(());
        }

        if self.header.is_none() {
            if !clean.starts_with('#') {
                return Err(Error::Bcf(BcfError::InvalidHeader {
                    detail: format!(
                        "encountered variant data on line {} before #CHROM header",
                        self.line_no
                    ),
                }));
            }
            if self.header_text.len().saturating_add(clean.len() + 1) > self.limits.max_header_bytes
            {
                return Err(Error::Bcf(BcfError::LimitExceeded {
                    detail: format!(
                        "VCF header exceeds max_header_bytes ({})",
                        self.limits.max_header_bytes
                    ),
                }));
            }
            self.header_text.push_str(clean);
            self.header_text.push('\n');
            if clean.starts_with("#CHROM\t") {
                let hdr = BcfHeader::parse(&self.header_text)?;
                let mut writer = BcfWriter::new(Vec::new(), &hdr, self.config.compression_level)?;
                drain_writer(&mut writer, out);
                self.header = Some(hdr);
                self.writer = Some(writer);
                self.header_text.clear();
                self.header_text.shrink_to_fit();
            }
            return Ok(());
        }

        self.records += 1;
        if self.records > self.limits.max_records {
            return Err(Error::Bcf(BcfError::LimitExceeded {
                detail: format!(
                    "VCF record count exceeded max_records ({})",
                    self.limits.max_records
                ),
            }));
        }
        let header = self.header.as_ref().unwrap();
        encode_vcf_data_line_with_scratch(
            header,
            clean,
            self.records,
            &mut self.rec_buf,
            &mut self.scratch,
        )?;
        let writer = self.writer.as_mut().unwrap();
        writer.write_record(&self.rec_buf)?;
        drain_writer(writer, out);
        Ok(())
    }
}

fn drain_writer(writer: &mut BcfWriter<Vec<u8>>, out: &mut Vec<u8>) {
    let buf = writer.inner_mut();
    if !buf.is_empty() {
        out.extend_from_slice(buf);
        buf.clear();
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser
// ---------------------------------------------------------------------------

/// Parse strict JSON configuration for `moonwater.vcf-to-bcf`.
///
/// Accepts `{}` or `{"compressionLevel": 0..=9}` (default `6`). Rejects unknown keys,
/// duplicate keys, non-integer/out-of-range values, and trailing tokens.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| Error::InvalidConfig(format!("config is not valid UTF-8: {e}")))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Config::default());
    }
    let mut p = JsonParser::new(trimmed.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut cfg = Config::default();
    let mut seen_level = false;

    if p.peek() == Some(b'}') {
        p.pos += 1;
        p.expect_eof()?;
        return Ok(cfg);
    }

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect_byte(b':')?;
        p.skip_ws();
        match key.as_str() {
            "compressionLevel" => {
                if seen_level {
                    return Err(Error::InvalidConfig(
                        "duplicate config key `compressionLevel`".to_string(),
                    ));
                }
                seen_level = true;
                let lvl = p.parse_u32("compressionLevel")?;
                if lvl > MAX_COMPRESSION_LEVEL {
                    return Err(Error::InvalidConfig(format!(
                        "compressionLevel must be in 0..={MAX_COMPRESSION_LEVEL}, got {lvl}"
                    )));
                }
                cfg.compression_level = lvl;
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
            Some(b'}') => {
                p.pos += 1;
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected `,` or `}` in config JSON object".to_string(),
                ));
            }
        }
    }

    p.expect_eof()?;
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
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::InvalidConfig(format!(
                "expected `{}` at byte {}",
                expected as char, self.pos
            )))
        }
    }

    fn expect_eof(&mut self) -> Result<(), Error> {
        self.skip_ws();
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(Error::InvalidConfig(format!(
                "unexpected trailing token at byte {}",
                self.pos
            )))
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = self
                    .peek()
                    .ok_or_else(|| Error::InvalidConfig("unterminated escape".to_string()))?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported JSON escape `\\{}`",
                            esc as char
                        )));
                    }
                }
            } else if b < 0x20 {
                return Err(Error::InvalidConfig(
                    "unescaped control character in JSON string".to_string(),
                ));
            } else {
                out.push(b as char);
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_u32(&mut self, field: &str) -> Result<u32, Error> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be a non-negative JSON integer"
            )));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be an integer, not a float"
            )));
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
        if raw.len() > 1 && raw.starts_with('0') {
            return Err(Error::InvalidConfig(format!(
                "leading zeros not allowed in JSON integer for `{field}`"
            )));
        }
        raw.parse::<u32>()
            .map_err(|_| Error::InvalidConfig(format!("integer out of range for `{field}`: {raw}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classification_separates_io_from_limits() {
        let io_err = Error::Io(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        assert!(!io_err.is_limit());
        assert_eq!(io_err.exit_code(), 1);
        assert_eq!(io_err.kind_name(), "io_error");

        let bcf_io = Error::Bcf(BcfError::Io(io::Error::other("disk failure")));
        assert!(!bcf_io.is_limit());
        assert_eq!(bcf_io.exit_code(), 1);
        assert_eq!(bcf_io.kind_name(), "io_error");

        let line_lim = Error::LineTooLong { line: 3, limit: 8 };
        assert!(line_lim.is_limit());
        assert_eq!(line_lim.exit_code(), 1);
        assert_eq!(line_lim.kind_name(), "line_too_long");

        let bcf_lim = Error::Bcf(BcfError::LimitExceeded {
            detail: "too many records".to_string(),
        });
        assert!(bcf_lim.is_limit());
        assert_eq!(bcf_lim.exit_code(), 1);
        assert_eq!(bcf_lim.kind_name(), "limit_exceeded");

        let bad_cfg = Error::InvalidConfig("bad level".to_string());
        assert!(!bad_cfg.is_limit());
        assert_eq!(bad_cfg.exit_code(), 2);
    }

    fn build_synthetic_vcf(n: usize, bad_indices: &[usize]) -> Vec<u8> {
        let mut s = String::from(
            "##fileformat=VCFv4.2\n\
             ##contig=<ID=chr1,length=1000000>\n\
             ##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n\
             ##INFO=<ID=AF,Number=A,Type=Float,Description=\"AF\">\n\
             ##FILTER=<ID=PASS,Description=\"All filters passed\">\n\
             ##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n\
             ##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n\
             #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n",
        );
        for i in 0..n {
            if bad_indices.contains(&i) {
                s.push_str(&format!(
                    "chr1\t{}\trs{i}\tA\tG\t40\tPASS\tBADTAG=1\tGT:DP\t0/1:12\t1/1:20\n",
                    i + 1
                ));
            } else {
                s.push_str(&format!(
                    "chr1\t{}\trs{i}\tA\tG\t40\tPASS\tDP={};AF=0.25\tGT:DP\t0/1:{}\t1/1:{}\n",
                    i + 1,
                    10 + (i % 50),
                    5 + (i % 20),
                    8 + (i % 30),
                ));
            }
        }
        s.into_bytes()
    }

    #[test]
    fn parallel_threads_match_single_thread_bit_for_bit() {
        let vcf = build_synthetic_vcf(2500, &[]);
        let cfg = Config::default();
        let ref_1t = convert_to_vec(
            &vcf,
            &cfg,
            Limits {
                threads: 1,
                ..Limits::default()
            },
        )
        .unwrap();
        for t in [2usize, 4] {
            let out = convert_to_vec(
                &vcf,
                &cfg,
                Limits {
                    threads: t,
                    ..Limits::default()
                },
            )
            .unwrap();
            assert_eq!(out, ref_1t, "threads={t} diverged from 1T BCF output");
        }
    }

    #[test]
    fn parallel_threads_report_earliest_record_error() {
        let vcf = build_synthetic_vcf(2500, &[12, 1100, 2200]);
        let cfg = Config::default();
        let err_1t = convert_to_vec(
            &vcf,
            &cfg,
            Limits {
                threads: 1,
                ..Limits::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err_1t.contains("record #13"), "unexpected error: {err_1t}");
        for t in [2usize, 4] {
            let err = convert_to_vec(
                &vcf,
                &cfg,
                Limits {
                    threads: t,
                    ..Limits::default()
                },
            )
            .unwrap_err()
            .to_string();
            assert_eq!(err, err_1t, "threads={t} did not report earliest error");
        }
    }
}
