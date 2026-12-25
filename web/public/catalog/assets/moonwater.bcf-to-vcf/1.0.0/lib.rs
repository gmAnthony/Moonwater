//! Moonwater Microtool: `moonwater.bcf-to-vcf`
//! Version: `1.0.0`
//! Contract: `specs/tools/bcf-to-vcf-v1.md` (GA4GH BCFv2.2 -> VCF 4.x, ADR-0019 Phase 2C)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter (`released`; `scientificValidation: "not-provided"`).
//! Reuses `moonwater-bcfio` (ADR-0004 pure-Rust `flate2`/`miniz_oxide`/`crc32fast`,
//! 0 new external crates, 0 C dependencies, `#![forbid(unsafe_code)]`).
//!
//! Provenance notice: This file is designed to be inspected and copied directly
//! into your own codebase. If you modify this file, update its provenance
//! identifiers—upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, Read, Write};

use moonwater_bcfio::{
    decode_record_to_vcf_bytes_with_scratch, BcfCodecScratch, BcfError, BcfEvent, BcfReader,
    BcfRecordBuf, PushBcfDecoder, PushBcfError,
};

pub use moonwater_bcfio::{
    Limits, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_RECORDS,
    DEFAULT_MAX_RECORD_BYTES, DEFAULT_THREADS,
};

/// Scientific/format configuration for `moonwater.bcf-to-vcf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Fail closed if the input stream lacks the canonical 28-byte SAMv1 §4.1.2 BGZF EOF block.
    pub require_bgzf_eof: bool,
    /// Strip `,IDX=<n>` BCF dictionary attributes from `##contig`/`##FILTER`/`##INFO`/`##FORMAT`
    /// header lines in the emitted VCF (default `true`, matching `bcftools view -Ov`).
    pub strip_idx_attributes: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            require_bgzf_eof: false,
            strip_idx_attributes: true,
        }
    }
}

/// Summary counters returned by [`convert_reader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvertStats {
    pub records_converted: u64,
    pub has_bgzf_eof: bool,
}

/// Structured error type for `moonwater.bcf-to-vcf`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    Bcf(BcfError),
    Io(io::Error),
}

impl Error {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::Bcf(err) => err.kind_name(),
            Error::Io(_) => "io_error",
        }
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Error::InvalidConfig(_) | Error::Io(_) => false,
            Error::Bcf(err) => err.is_limit(),
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) => 2,
            Error::Bcf(err) => err.exit_code(),
            Error::Io(_) => 1,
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
            Error::InvalidConfig(_) => None,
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

/// Stream a BGZF/gzip BCFv2.2 reader into a plain-text VCF 4.x writer.
pub fn convert_reader<R: Read, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: Limits,
) -> Result<ConvertStats, Error> {
    let mut bcf = BcfReader::new(reader, limits)?;
    let header_text = bcf.header().to_vcf_header_text(config.strip_idx_attributes);
    writer.write_all(header_text.as_bytes())?;

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        let count = convert_records_parallel(&mut bcf, &mut writer, limits.threads)?;
        let has_bgzf_eof = bcf.finish(config.require_bgzf_eof)?;
        writer.flush()?;
        return Ok(ConvertStats {
            records_converted: count,
            has_bgzf_eof,
        });
    }

    const OUT_BATCH_FLUSH_BYTES: usize = 256 * 1024;
    let mut rec = BcfRecordBuf::default();
    let mut scratch = BcfCodecScratch::new();
    let mut out_buf = Vec::with_capacity(OUT_BATCH_FLUSH_BYTES + 4096);
    let mut count = 0u64;

    while bcf.next_record(&mut rec)? {
        count += 1;
        decode_record_to_vcf_bytes_with_scratch(
            bcf.header(),
            &rec,
            count,
            &mut out_buf,
            &mut scratch,
        )?;
        if out_buf.len() >= OUT_BATCH_FLUSH_BYTES {
            writer.write_all(&out_buf)?;
            out_buf.clear();
        }
    }
    if !out_buf.is_empty() {
        writer.write_all(&out_buf)?;
        out_buf.clear();
    }

    let has_bgzf_eof = bcf.finish(config.require_bgzf_eof)?;
    writer.flush()?;
    Ok(ConvertStats {
        records_converted: count,
        has_bgzf_eof,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn convert_records_parallel<R: Read, W: Write>(
    bcf: &mut BcfReader<R>,
    writer: &mut W,
    threads: usize,
) -> Result<u64, Error> {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    const BATCH_MAX_RECORDS: usize = 512;
    const BATCH_TARGET_BYTES: usize = 256 * 1024;

    struct DecodeJob {
        batch_id: u64,
        first_record_index: u64,
        records: Vec<BcfRecordBuf>,
        out: Vec<u8>,
    }

    struct DecodeDone {
        batch_id: u64,
        records: Vec<BcfRecordBuf>,
        result: Result<Vec<u8>, BcfError>,
    }

    let header = bcf.header().clone();
    let header_ref = &header;
    let max_in_flight = threads.saturating_mul(2).max(2);
    let earliest_err = AtomicU64::new(u64::MAX);

    std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<DecodeJob>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) = mpsc::sync_channel::<DecodeDone>(max_in_flight);

        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            let err_fence = &earliest_err;
            handles.push(scope.spawn(move || {
                let mut scratch = BcfCodecScratch::new();
                loop {
                    let job = {
                        let guard = rx.lock().expect("bcf-to-vcf work queue poisoned");
                        guard.recv()
                    };
                    let Ok(mut job) = job else {
                        break;
                    };
                    job.out.clear();
                    let mut res: Result<(), BcfError> = Ok(());
                    for (offset, rec) in job.records.iter().enumerate() {
                        let rec_idx = job.first_record_index + offset as u64;
                        if rec_idx >= err_fence.load(Ordering::Relaxed) {
                            break;
                        }
                        if let Err(e) = decode_record_to_vcf_bytes_with_scratch(
                            header_ref,
                            rec,
                            rec_idx,
                            &mut job.out,
                            &mut scratch,
                        ) {
                            err_fence.fetch_min(rec_idx, Ordering::Relaxed);
                            res = Err(e);
                            break;
                        }
                    }
                    let msg = DecodeDone {
                        batch_id: job.batch_id,
                        records: job.records,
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
        let mut records_read: u64 = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder: BTreeMap<u64, Result<Vec<u8>, BcfError>> = BTreeMap::new();
        let mut free_batches: Vec<Vec<BcfRecordBuf>> = Vec::with_capacity(max_in_flight);
        let mut free_outs: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);

        let loop_res: Result<u64, Error> = loop {
            while let Ok(msg) = out_rx.try_recv() {
                in_flight -= 1;
                if free_batches.len() < max_in_flight {
                    free_batches.push(msg.records);
                }
                reorder.insert(msg.batch_id, msg.result);
            }

            let mut flush_err: Option<Error> = None;
            while let Some(outcome) = reorder.remove(&next_write_id) {
                next_write_id += 1;
                match outcome {
                    Ok(bytes) => {
                        let wres = writer.write_all(&bytes);
                        if free_outs.len() < max_in_flight {
                            free_outs.push(bytes);
                        }
                        if let Err(io_err) = wres {
                            flush_err = Some(Error::Io(io_err));
                            break;
                        }
                    }
                    Err(bcf_err) => {
                        flush_err = Some(Error::Bcf(bcf_err));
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
                break Ok(records_read);
            }

            if !reader_done && records_read >= earliest_err.load(Ordering::Relaxed) {
                reader_done = true;
                work_tx = None;
                continue;
            }

            if !reader_done && (in_flight + reorder.len()) < max_in_flight {
                let mut batch = free_batches
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(BATCH_MAX_RECORDS));
                let first_record_index = records_read + 1;
                let mut batch_bytes = 0usize;
                let mut used = 0usize;
                let mut hit_eof = false;
                let mut read_fail: Option<Error> = None;

                while used < BATCH_MAX_RECORDS && batch_bytes < BATCH_TARGET_BYTES {
                    if used == batch.len() {
                        batch.push(BcfRecordBuf::default());
                    }
                    match bcf.next_record(&mut batch[used]) {
                        Ok(true) => {
                            records_read += 1;
                            batch_bytes += batch[used].shared.len() + batch[used].indiv.len();
                            used += 1;
                        }
                        Ok(false) => {
                            hit_eof = true;
                            break;
                        }
                        Err(e) => {
                            read_fail = Some(Error::Bcf(e));
                            break;
                        }
                    }
                }

                batch.truncate(used);
                if used > 0 {
                    let out = free_outs
                        .pop()
                        .unwrap_or_else(|| Vec::with_capacity(batch_bytes * 3));
                    let job = DecodeJob {
                        batch_id: next_submit_id,
                        first_record_index,
                        records: batch,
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
                        if free_batches.len() < max_in_flight {
                            free_batches.push(msg.records);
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

/// Convert an in-memory BCFv2.2 buffer into a plain-text VCF 4.x byte vector.
pub fn convert_to_vec(input: &[u8], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    convert_reader(input, &mut out, config, limits)?;
    Ok(out)
}

/// Push-based incremental BCFv2.2 -> VCF 4.x stream (`moonwater-stream-v1`).
pub struct BcfToVcfStream {
    config: Config,
    decoder: PushBcfDecoder,
    scratch: BcfCodecScratch,
}

impl BcfToVcfStream {
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            config,
            decoder: PushBcfDecoder::new(limits),
            scratch: BcfCodecScratch::new(),
        }
    }

    /// Push compressed BCF bytes and append decoded VCF bytes directly to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let strip_idx = self.config.strip_idx_attributes;
        let scratch = &mut self.scratch;
        self.decoder
            .push(chunk, |event| match event {
                BcfEvent::Header(header) => {
                    let hdr = header.to_vcf_header_text(strip_idx);
                    out.extend_from_slice(hdr.as_bytes());
                    Ok(())
                }
                BcfEvent::Record {
                    header,
                    record,
                    record_index,
                } => {
                    let start_len = out.len();
                    if let Err(e) = decode_record_to_vcf_bytes_with_scratch(
                        header,
                        record,
                        record_index,
                        out,
                        scratch,
                    ) {
                        out.truncate(start_len);
                        return Err(Error::Bcf(e));
                    }
                    Ok(())
                }
            })
            .map_err(map_push_err)
    }

    /// Finalize the BCF stream, flush trailing decoded records, and verify optional BGZF EOF.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<bool, Error> {
        let strip_idx = self.config.strip_idx_attributes;
        let require_eof = self.config.require_bgzf_eof;
        let scratch = &mut self.scratch;
        self.decoder
            .finish(require_eof, |event| match event {
                BcfEvent::Header(header) => {
                    let hdr = header.to_vcf_header_text(strip_idx);
                    out.extend_from_slice(hdr.as_bytes());
                    Ok(())
                }
                BcfEvent::Record {
                    header,
                    record,
                    record_index,
                } => {
                    let start_len = out.len();
                    if let Err(e) = decode_record_to_vcf_bytes_with_scratch(
                        header,
                        record,
                        record_index,
                        out,
                        scratch,
                    ) {
                        out.truncate(start_len);
                        return Err(Error::Bcf(e));
                    }
                    Ok(())
                }
            })
            .map_err(map_push_err)
    }
}

fn map_push_err(err: PushBcfError<Error>) -> Error {
    match err {
        PushBcfError::Bcf(e) => Error::Bcf(e),
        PushBcfError::Callback(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser
// ---------------------------------------------------------------------------

/// Parse strict JSON configuration for `moonwater.bcf-to-vcf`.
///
/// Accepts `{}` or any subset of `requireBgzfEof` (bool, default `false`) and
/// `stripIdxAttributes` (bool, default `true`). Rejects unknown keys, duplicate
/// keys, wrong types, and trailing tokens.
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
    let mut seen_require_eof = false;
    let mut seen_strip_idx = false;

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
            "requireBgzfEof" => {
                if seen_require_eof {
                    return Err(Error::InvalidConfig(
                        "duplicate config key `requireBgzfEof`".to_string(),
                    ));
                }
                seen_require_eof = true;
                cfg.require_bgzf_eof = p.parse_bool("requireBgzfEof")?;
            }
            "stripIdxAttributes" => {
                if seen_strip_idx {
                    return Err(Error::InvalidConfig(
                        "duplicate config key `stripIdxAttributes`".to_string(),
                    ));
                }
                seen_strip_idx = true;
                cfg.strip_idx_attributes = p.parse_bool("stripIdxAttributes")?;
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

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "field `{field}` must be a JSON boolean"
            )))
        }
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

        let decomp = Error::Bcf(BcfError::DecompressedTooLarge { limit: 16 });
        assert!(decomp.is_limit());
        assert_eq!(decomp.exit_code(), 1);
        assert_eq!(decomp.kind_name(), "decompressed_too_large");

        let lim = Error::Bcf(BcfError::LimitExceeded {
            detail: "too many records".to_string(),
        });
        assert!(lim.is_limit());
        assert_eq!(lim.exit_code(), 1);
        assert_eq!(lim.kind_name(), "limit_exceeded");

        let cfg = Error::InvalidConfig("bad key".to_string());
        assert!(!cfg.is_limit());
        assert_eq!(cfg.exit_code(), 2);
    }

    fn build_synthetic_bcf(n: usize, bad_indices: &[usize]) -> Vec<u8> {
        use moonwater_bcfio::{BcfHeader, BcfRecordBuf, BcfWriter};
        let hdr_text = concat!(
            "##fileformat=VCFv4.2\n",
            "##contig=<ID=chr1,length=1000000>\n",
            "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n",
            "##FILTER=<ID=PASS,Description=\"All filters passed\">\n",
            "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        );
        let hdr = BcfHeader::parse(hdr_text).unwrap();
        let mut w = BcfWriter::new(Vec::new(), &hdr, 6).unwrap();
        let mut rec = BcfRecordBuf::default();
        let gt_idx = hdr.format_def("GT").unwrap().idx as u8;
        for i in 0..n {
            let rid: i32 = if bad_indices.contains(&i) { 99 } else { 0 };
            let pos: i32 = i as i32;
            let rlen: i32 = 1;
            let qual_bits: u32 = 40.0f32.to_bits();
            let n_info_allele: u32 = 2u32 << 16; // n_info = 0, n_allele = 2
            let n_fmt_sample: u32 = (1u32 << 24) | 1u32; // n_fmt = 1, n_sample = 1
            rec.clear();
            rec.shared.extend_from_slice(&rid.to_le_bytes());
            rec.shared.extend_from_slice(&pos.to_le_bytes());
            rec.shared.extend_from_slice(&rlen.to_le_bytes());
            rec.shared.extend_from_slice(&qual_bits.to_le_bytes());
            rec.shared.extend_from_slice(&n_info_allele.to_le_bytes());
            rec.shared.extend_from_slice(&n_fmt_sample.to_le_bytes());
            // ID = "." (empty string, type 7 len 0 -> 0x07)
            rec.shared.push(0x07);
            // REF = "A" (type 7 len 1 -> 0x17, 'A')
            rec.shared.extend_from_slice(&[0x17, b'A']);
            // ALT = "G"
            rec.shared.extend_from_slice(&[0x17, b'G']);
            // FILTER = PASS (idx 0, int8 len 1 -> 0x11, 0)
            rec.shared.extend_from_slice(&[0x11, 0]);
            // FORMAT GT (idx for GT, int8 len 1 -> 0x11, idx), values int8 len 2 -> 0x21, 2, 4 (0/1)
            rec.indiv.extend_from_slice(&[0x11, gt_idx, 0x21, 2, 4]);
            w.write_record(&rec).unwrap();
        }
        w.finish().unwrap()
    }

    #[test]
    fn parallel_threads_match_single_thread_bit_for_bit() {
        let bcf = build_synthetic_bcf(1600, &[]);
        let cfg = Config::default();
        let ref_1t = convert_to_vec(
            &bcf,
            &cfg,
            Limits {
                threads: 1,
                ..Limits::default()
            },
        )
        .unwrap();
        for t in [2usize, 4] {
            let out = convert_to_vec(
                &bcf,
                &cfg,
                Limits {
                    threads: t,
                    ..Limits::default()
                },
            )
            .unwrap();
            assert_eq!(out, ref_1t, "threads={t} diverged from 1T VCF output");
        }
    }

    #[test]
    fn parallel_threads_report_earliest_record_error() {
        let bcf = build_synthetic_bcf(1600, &[10, 600, 1200]);
        let cfg = Config::default();
        let err_1t = convert_to_vec(
            &bcf,
            &cfg,
            Limits {
                threads: 1,
                ..Limits::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err_1t.contains("11"), "unexpected error: {err_1t}");
        for t in [2usize, 4] {
            let err = convert_to_vec(
                &bcf,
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
