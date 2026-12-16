//! Deterministic streaming SAMv1 §4.2 BAM record & tag filter microtool (`moonwater.bam-filter`).
//!
//! Tool ID: `moonwater.bam-filter`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-filter-v1.md`
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter (Constitution Article 10, ADR-0017 Pillar 2
//! reusing ADR-0004/ADR-0012 `moonwater-bamio` pure-Rust `flate2` / `miniz_oxide` + `crc32fast`).
//! Data-flow: `O(1)-streaming`; inputs `alignments` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `0.1.0` source. If you copy and edit this file, update this header
//! and re-validate against your own tests.
//!
//! Scientific validation: `not-provided`.
//!
//! ```
//! use moonwater_bam_filter::{filter_to_vec, Config, Limits, BGZF_EOF_BLOCK};
//! use moonwater_bamio::{BamWriter, ReferenceSeq};
//!
//! let refs = vec![ReferenceSeq { name: "chr1".to_string(), length: 100 }];
//! let bam = BamWriter::new(Vec::new(), b"@HD\tVN:1.6\n", &refs, 6).unwrap().finish().unwrap();
//! let filtered = filter_to_vec(bam.as_slice(), &Config::default(), Limits::default()).unwrap();
//! assert!(filtered.ends_with(&BGZF_EOF_BLOCK));
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};

use moonwater_bamio::{
    BamError, BamHeader, BamReader, BamRecordBuf, BamRecordWriteRef, BamWriter, PushBamDecoder,
    PushBamError, DEFAULT_COMPRESSION_LEVEL, MAX_COMPRESSION_LEVEL,
};

pub use moonwater_bamio::{
    Limits, BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
};

/// Explicit 0-based half-open genomic region `[start, end)` on `chrom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub chrom: String,
    pub start: u32,
    pub end: u32,
}

/// Guardrail policy when `regions` is non-empty and UCSC vs. Ensembl contig mismatch is detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with exit code `2` (`chrom_naming_mismatch`) and 0 output bytes.
    #[default]
    Reject,
    /// Emit valid header-only BAM without failing on contig naming mismatch.
    Ignore,
}

impl ChromMismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChromMismatchPolicy::Reject => "reject",
            ChromMismatchPolicy::Ignore => "ignore",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "reject" => Some(ChromMismatchPolicy::Reject),
            "ignore" => Some(ChromMismatchPolicy::Ignore),
            _ => None,
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-filter` v0.1.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Retain only records where `(flag & include_flags) == include_flags` (default `0`).
    pub include_flags: u16,
    /// Exclude records where `(flag & exclude_flags) != 0` (default `0`).
    pub exclude_flags: u16,
    /// Minimum MAPQ (`0` allows all including `255`; `>0` excludes `mapq == 255` and `mapq < min_mapq`).
    pub min_mapq: u8,
    /// Minimum read sequence length `l_seq >= min_read_length` (default `0`).
    pub min_read_length: u32,
    /// Optional 0-based half-open target intervals (`None` = no region filter; `Some([])` = drop all).
    pub regions: Option<Vec<Region>>,
    /// Guardrail for UCSC vs. Ensembl contig naming mismatch when `regions` is non-empty.
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    /// Optional list of 2-byte ASCII auxiliary tags to drop (mutually exclusive with `keep_tags`).
    pub strip_tags: Option<Vec<[u8; 2]>>,
    /// Optional list of 2-byte ASCII auxiliary tags to keep (mutually exclusive with `strip_tags`).
    pub keep_tags: Option<Vec<[u8; 2]>>,
    /// Output BGZF DEFLATE compression level in `0..=9` (default `6`).
    pub compression_level: u32,
    /// Require trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` on input (default `false`).
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            include_flags: 0,
            exclude_flags: 0,
            min_mapq: 0,
            min_read_length: 0,
            regions: None,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            strip_tags: None,
            keep_tags: None,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate all configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} out of range; expected integer in 0..=9",
                self.compression_level
            )));
        }
        if self.strip_tags.is_some() && self.keep_tags.is_some() {
            return Err(Error::InvalidConfig(
                "`stripTags` and `keepTags` are mutually exclusive".to_string(),
            ));
        }
        if let Some(regions) = &self.regions {
            for r in regions {
                if r.chrom.is_empty() {
                    return Err(Error::InvalidConfig(
                        "region `chrom` must be non-empty".to_string(),
                    ));
                }
                if r.start >= r.end {
                    return Err(Error::InvalidConfig(format!(
                        "region start ({}) must be strictly less than end ({})",
                        r.start, r.end
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Structured PHI-safe error for `moonwater.bam-filter`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    ChromNamingMismatch,
    Bam(BamError),
}

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        Error::Bam(err)
    }
}

impl Error {
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) => 3,
            Error::ChromNamingMismatch => 2,
            Error::Bam(err) => err.exit_code(),
        }
    }

    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::ChromNamingMismatch => "chrom_naming_mismatch",
            Error::Bam(err) => err.kind_name(),
        }
    }

    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Error::InvalidConfig(_) | Error::ChromNamingMismatch => None,
            Error::Bam(err) => err.record_index(),
        }
    }

    pub const fn is_limit(&self) -> bool {
        match self {
            Error::InvalidConfig(_) | Error::ChromNamingMismatch => false,
            Error::Bam(err) => err.is_limit(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::ChromNamingMismatch => write!(
                f,
                "chromosome naming mismatch detected between regions and BAM header (e.g. chr1 vs 1); harmonize contig names or set chromMismatchPolicy to \"ignore\""
            ),
            Error::Bam(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::InvalidConfig(_) | Error::ChromNamingMismatch => None,
            Error::Bam(err) => Some(err),
        }
    }
}

// ---------------------------------------------------------------------------
// Pre-indexed region matcher + contig naming guardrail
// ---------------------------------------------------------------------------

fn normalize_contig_key(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let stripped = lower.strip_prefix("chr").unwrap_or(&lower);
    if stripped == "m" || stripped == "mt" {
        "mt".to_string()
    } else {
        stripped.to_string()
    }
}

/// Merged disjoint 0-based half-open intervals per BAM `ref_id`.
struct RegionIndex {
    /// `by_ref[ref_id]` holds sorted disjoint `[start, end)` intervals.
    by_ref: Vec<Vec<(i64, i64)>>,
}

impl RegionIndex {
    fn build(
        regions: &[Region],
        header: &BamHeader,
        policy: ChromMismatchPolicy,
    ) -> Result<Self, Error> {
        let mut ref_map: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, r) in header.references.iter().enumerate() {
            ref_map.insert(r.name.as_str(), idx);
        }

        let mut by_ref: Vec<Vec<(i64, i64)>> = vec![Vec::new(); header.references.len()];
        let mut matched_any = false;
        for reg in regions {
            if let Some(&ref_id) = ref_map.get(reg.chrom.as_str()) {
                matched_any = true;
                by_ref[ref_id].push((i64::from(reg.start), i64::from(reg.end)));
            }
        }

        if !regions.is_empty()
            && !header.references.is_empty()
            && !matched_any
            && policy == ChromMismatchPolicy::Reject
        {
            let bam_norm: BTreeSet<String> = header
                .references
                .iter()
                .map(|r| normalize_contig_key(&r.name))
                .collect();
            let has_mismatch = regions
                .iter()
                .any(|reg| bam_norm.contains(&normalize_contig_key(&reg.chrom)));
            if has_mismatch {
                return Err(Error::ChromNamingMismatch);
            }
        }

        // Sort and merge overlapping/adjacent intervals per reference for O(log R) overlap lookup.
        for list in &mut by_ref {
            if list.len() <= 1 {
                continue;
            }
            list.sort_unstable();
            let mut merged: Vec<(i64, i64)> = Vec::with_capacity(list.len());
            for &(s, e) in list.iter() {
                if let Some(last) = merged.last_mut() {
                    if s <= last.1 {
                        if e > last.1 {
                            last.1 = e;
                        }
                        continue;
                    }
                }
                merged.push((s, e));
            }
            *list = merged;
        }

        Ok(Self { by_ref })
    }

    #[inline]
    fn overlaps(&self, ref_id: usize, read_start: i64, read_end: i64) -> bool {
        let Some(intervals) = self.by_ref.get(ref_id) else {
            return false;
        };
        if intervals.is_empty() {
            return false;
        }
        // First interval whose end > read_start.
        let idx = intervals.partition_point(|&(_, end)| end <= read_start);
        if let Some(&(start, _)) = intervals.get(idx) {
            start < read_end
        } else {
            false
        }
    }
}

fn record_passes(
    rec: &BamRecordBuf,
    config: &Config,
    region_index: Option<&RegionIndex>,
) -> Result<bool, BamError> {
    let flag = rec.flag();
    if (flag & config.include_flags) != config.include_flags {
        return Ok(false);
    }
    if (flag & config.exclude_flags) != 0 {
        return Ok(false);
    }
    if config.min_mapq > 0 {
        let mq = rec.mapq();
        if mq == 255 || mq < config.min_mapq {
            return Ok(false);
        }
    }
    if rec.l_seq() < config.min_read_length {
        return Ok(false);
    }
    if let Some(index) = region_index {
        if rec.is_unmapped() || rec.ref_id() < 0 || rec.pos() < 0 {
            return Ok(false);
        }
        let mut ref_consumed: i64 = 0;
        for (op, len) in rec.effective_cigar_ops()? {
            if op.consumes_reference() {
                ref_consumed = ref_consumed.saturating_add(i64::from(len));
            }
        }
        let read_start = i64::from(rec.pos());
        let read_end = read_start.saturating_add(ref_consumed.max(1));
        if !index.overlaps(rec.ref_id() as usize, read_start, read_end) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn filter_aux_into(
    rec: &BamRecordBuf,
    strip_tags: Option<&[[u8; 2]]>,
    keep_tags: Option<&[[u8; 2]]>,
    out: &mut Vec<u8>,
) -> Result<(), BamError> {
    out.clear();
    let is_cg_sentinel = rec.is_cg_sentinel();
    for field in rec.aux_raw_iter() {
        let field = field?;
        let keep = if is_cg_sentinel && field.tag == *b"CG" && field.val_type == b'B' {
            // Preserve SAMv1 §4.2.2 CG:B,I long CIGAR to keep BAM records valid.
            true
        } else if let Some(strip) = strip_tags {
            !strip.contains(&field.tag)
        } else if let Some(keep_list) = keep_tags {
            keep_list.contains(&field.tag)
        } else {
            true
        };
        if keep {
            out.extend_from_slice(field.raw);
        }
    }
    Ok(())
}

fn write_filtered_record<W: Write>(
    writer: &mut BamWriter<W>,
    rec: &BamRecordBuf,
    config: &Config,
    aux_buf: &mut Vec<u8>,
) -> Result<(), BamError> {
    if config.strip_tags.is_none() && config.keep_tags.is_none() {
        writer.write_record(rec)
    } else {
        filter_aux_into(
            rec,
            config.strip_tags.as_deref(),
            config.keep_tags.as_deref(),
            aux_buf,
        )?;
        writer.write_record_parts(&BamRecordWriteRef {
            ref_id: rec.ref_id(),
            pos: rec.pos(),
            mapq: rec.mapq(),
            bin: rec.bin(),
            flag: rec.flag(),
            next_ref_id: rec.next_ref_id(),
            next_pos: rec.next_pos(),
            tlen: rec.tlen(),
            read_name: rec.read_name_bytes(),
            cigar: rec.cigar_words(),
            l_seq: rec.l_seq(),
            seq_packed: rec.seq_packed(),
            qual: rec.qual_bytes(),
            aux: aux_buf.as_slice(),
        })
    }
}

/// Stream-filter a BGZF/gzip-compressed BAM from `reader` and emit a deterministic
/// BGZF-compressed BAM to `writer`.
pub fn filter<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<(), Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let mut bam_reader = BamReader::new_with_header_text(reader, limits)?;
    let region_index = match &config.regions {
        Some(regs) => Some(RegionIndex::build(
            regs,
            bam_reader.header(),
            config.chrom_mismatch_policy,
        )?),
        None => None,
    };

    let raw_header = bam_reader.header().header_text.as_deref().unwrap_or(b"");
    let mut bam_writer = BamWriter::with_threads(
        writer,
        raw_header,
        &bam_reader.header().references,
        config.compression_level,
        limits.threads,
    )?;

    let mut rec = BamRecordBuf::new();
    let mut aux_buf = Vec::new();
    while bam_reader.next_record(&mut rec)? {
        if record_passes(&rec, config, region_index.as_ref())? {
            write_filtered_record(&mut bam_writer, &rec, config, &mut aux_buf)?;
        }
    }

    bam_reader.finish(config.require_bgzf_eof)?;
    bam_writer.finish()?;
    Ok(())
}

/// Convenience helper filtering a BAM reader into an in-memory BGZF BAM byte vector.
pub fn filter_to_vec<R: Read>(
    reader: R,
    config: &Config,
    limits: Limits,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    filter(reader, &mut out, config, limits)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Push-streaming engine (`ADR-0013` / `moonwater-stream-v1`)
// ---------------------------------------------------------------------------

struct StreamWriterState {
    writer: BamWriter<Vec<u8>>,
    region_index: Option<RegionIndex>,
}

/// Incremental push-based streaming BAM filter (`O(1)` steady-state RAM,
/// emitting completed BGZF blocks into `out` during [`Self::push`]).
pub struct BamFilterStream {
    config: Config,
    decoder: PushBamDecoder,
    writer_state: Option<StreamWriterState>,
    aux_buf: Vec<u8>,
}

impl BamFilterStream {
    /// Construct a new streaming BAM filter with explicit configuration and limits.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let decoder = PushBamDecoder::with_options(limits, config.require_bgzf_eof, true);
        Ok(Self {
            config,
            decoder,
            writer_state: None,
            aux_buf: Vec::new(),
        })
    }

    fn ensure_writer<'a>(
        writer_state: &'a mut Option<StreamWriterState>,
        header: &BamHeader,
        config: &Config,
    ) -> Result<&'a mut StreamWriterState, Error> {
        if writer_state.is_none() {
            let region_index = match &config.regions {
                Some(regs) => Some(RegionIndex::build(
                    regs,
                    header,
                    config.chrom_mismatch_policy,
                )?),
                None => None,
            };
            let raw_header = header.header_text.as_deref().unwrap_or(b"");
            let writer = BamWriter::new(
                Vec::new(),
                raw_header,
                &header.references,
                config.compression_level,
            )?;
            *writer_state = Some(StreamWriterState {
                writer,
                region_index,
            });
        }
        Ok(writer_state.as_mut().expect("writer initialized"))
    }

    /// Push a chunk of compressed BAM bytes and drain any completed output BGZF blocks into `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let writer_state = &mut self.writer_state;
        let aux_buf = &mut self.aux_buf;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let state = Self::ensure_writer(writer_state, header, config)?;
            if record_passes(rec, config, state.region_index.as_ref())? {
                write_filtered_record(&mut state.writer, rec, config, aux_buf)?;
                let inner = state.writer.inner_mut();
                if !inner.is_empty() {
                    out.extend_from_slice(inner);
                    inner.clear();
                }
            }
            Ok(())
        };

        self.decoder.push(chunk, &mut on_rec).map_err(map_push_err)
    }

    /// Finalize the BAM stream, flushing the final BGZF block and 28-byte EOF marker into `out`.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let writer_state = &mut self.writer_state;
        let aux_buf = &mut self.aux_buf;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let state = Self::ensure_writer(writer_state, header, config)?;
            if record_passes(rec, config, state.region_index.as_ref())? {
                write_filtered_record(&mut state.writer, rec, config, aux_buf)?;
                let inner = state.writer.inner_mut();
                if !inner.is_empty() {
                    out.extend_from_slice(inner);
                    inner.clear();
                }
            }
            Ok(())
        };

        let (header, _has_eof) = self.decoder.finish(&mut on_rec).map_err(map_push_err)?;
        let _ = Self::ensure_writer(writer_state, &header, config)?;
        let state = writer_state.take().expect("writer initialized");
        let tail = state.writer.finish()?;
        out.extend_from_slice(&tail);
        Ok(())
    }
}

fn map_push_err(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(e) => Error::Bam(e),
        PushBamError::Callback(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser
// ---------------------------------------------------------------------------

/// Parse strict `schema.moonwater.bam-filter.v1` JSON configuration.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let mut p = JsonParser::new(text);
    p.skip_ws();
    p.expect_byte(b'{')?;

    let mut cfg = Config::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    p.skip_ws();
    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config field `{key}`"
                )));
            }
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "includeFlags" => {
                    let v = p.parse_u64("includeFlags")?;
                    cfg.include_flags = u16::try_from(v).map_err(|_| {
                        Error::InvalidConfig(format!(
                            "includeFlags {v} out of range; expected integer in 0..=65535"
                        ))
                    })?;
                }
                "excludeFlags" => {
                    let v = p.parse_u64("excludeFlags")?;
                    cfg.exclude_flags = u16::try_from(v).map_err(|_| {
                        Error::InvalidConfig(format!(
                            "excludeFlags {v} out of range; expected integer in 0..=65535"
                        ))
                    })?;
                }
                "minMapq" => {
                    let v = p.parse_u64("minMapq")?;
                    cfg.min_mapq = u8::try_from(v).map_err(|_| {
                        Error::InvalidConfig(format!(
                            "minMapq {v} out of range; expected integer in 0..=255"
                        ))
                    })?;
                }
                "minReadLength" => {
                    let v = p.parse_u64("minReadLength")?;
                    cfg.min_read_length = u32::try_from(v).map_err(|_| {
                        Error::InvalidConfig(format!("minReadLength {v} out of u32 range"))
                    })?;
                }
                "regions" => {
                    if p.try_null() {
                        cfg.regions = None;
                    } else {
                        cfg.regions = Some(p.parse_regions()?);
                    }
                }
                "chromMismatchPolicy" => {
                    let val = p.parse_string()?;
                    cfg.chrom_mismatch_policy =
                        ChromMismatchPolicy::from_config_str(&val).ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "invalid `chromMismatchPolicy` `{val}`; expected `reject` or `ignore`"
                            ))
                        })?;
                }
                "stripTags" => {
                    if p.try_null() {
                        cfg.strip_tags = None;
                    } else {
                        cfg.strip_tags = Some(p.parse_tag_list("stripTags")?);
                    }
                }
                "keepTags" => {
                    if p.try_null() {
                        cfg.keep_tags = None;
                    } else {
                        cfg.keep_tags = Some(p.parse_tag_list("keepTags")?);
                    }
                }
                "compressionLevel" => {
                    let v = p.parse_u64("compressionLevel")?;
                    if v > u64::from(MAX_COMPRESSION_LEVEL) {
                        return Err(Error::InvalidConfig(format!(
                            "compressionLevel {v} out of range; expected integer in 0..=9"
                        )));
                    }
                    cfg.compression_level = v as u32;
                }
                "requireBgzfEof" => {
                    cfg.require_bgzf_eof = p.parse_bool("requireBgzfEof")?;
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config field `{other}`"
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
                        "expected `,` or `}` in JSON config object".to_string(),
                    ));
                }
            }
        }
    }
    p.expect_byte(b'}')?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after JSON config object".to_string(),
        ));
    }

    cfg.validate()?;
    Ok(cfg)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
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
                "expected `{}` in JSON config",
                expected as char
            )))
        }
    }

    fn try_null(&mut self) -> bool {
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            true
        } else {
            false
        }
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
                "field `{field}` must be a boolean"
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be a non-negative integer"
            )));
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be an unsigned integer"
            )));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be an integer, not a float"
            )));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig(format!("invalid UTF-8 in `{field}`")))?;
        if s.len() > 1 && s.starts_with('0') {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` has invalid leading zero"
            )));
        }
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("field `{field}` integer out of u64 range")))
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(Error::InvalidConfig(
                            "unterminated escape in JSON string".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in JSON config string".to_string(),
                            ));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                _ => {
                    let start = self.pos - 1;
                    let ch = std::str::from_utf8(&self.bytes[start..])
                        .ok()
                        .and_then(|s| s.chars().next())
                        .ok_or_else(|| {
                            Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                        })?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_tag_list(&mut self, field: &str) -> Result<Vec<[u8; 2]>, Error> {
        self.expect_byte(b'[')?;
        let mut tags = Vec::new();
        self.skip_ws();
        if self.peek() != Some(b']') {
            loop {
                self.skip_ws();
                let s = self.parse_string()?;
                let b = s.as_bytes();
                if b.len() != 2 || !b[0].is_ascii_alphanumeric() || !b[1].is_ascii_alphanumeric() {
                    return Err(Error::InvalidConfig(format!(
                        "invalid SAM tag `{s}` in `{field}`; expected 2-character ASCII alphanumeric tag"
                    )));
                }
                tags.push([b[0], b[1]]);
                self.skip_ws();
                match self.peek() {
                    Some(b',') => self.pos += 1,
                    Some(b']') => break,
                    _ => {
                        return Err(Error::InvalidConfig(format!(
                            "expected `,` or `]` in `{field}` array"
                        )));
                    }
                }
            }
        }
        self.expect_byte(b']')?;
        Ok(tags)
    }

    fn parse_regions(&mut self) -> Result<Vec<Region>, Error> {
        self.expect_byte(b'[')?;
        let mut regions = Vec::new();
        self.skip_ws();
        if self.peek() != Some(b']') {
            loop {
                self.skip_ws();
                self.expect_byte(b'{')?;
                let mut chrom: Option<String> = None;
                let mut start: Option<u32> = None;
                let mut end: Option<u32> = None;
                self.skip_ws();
                if self.peek() != Some(b'}') {
                    loop {
                        self.skip_ws();
                        let k = self.parse_string()?;
                        self.skip_ws();
                        self.expect_byte(b':')?;
                        self.skip_ws();
                        match k.as_str() {
                            "chrom" => {
                                if chrom.is_some() {
                                    return Err(Error::InvalidConfig(
                                        "duplicate `chrom` field in region".to_string(),
                                    ));
                                }
                                chrom = Some(self.parse_string()?);
                            }
                            "start" => {
                                if start.is_some() {
                                    return Err(Error::InvalidConfig(
                                        "duplicate `start` field in region".to_string(),
                                    ));
                                }
                                let v = self.parse_u64("regions[].start")?;
                                start = Some(u32::try_from(v).map_err(|_| {
                                    Error::InvalidConfig(
                                        "regions[].start out of u32 range".to_string(),
                                    )
                                })?);
                            }
                            "end" => {
                                if end.is_some() {
                                    return Err(Error::InvalidConfig(
                                        "duplicate `end` field in region".to_string(),
                                    ));
                                }
                                let v = self.parse_u64("regions[].end")?;
                                end = Some(u32::try_from(v).map_err(|_| {
                                    Error::InvalidConfig(
                                        "regions[].end out of u32 range".to_string(),
                                    )
                                })?);
                            }
                            other => {
                                return Err(Error::InvalidConfig(format!(
                                    "unknown region field `{other}`"
                                )));
                            }
                        }
                        self.skip_ws();
                        match self.peek() {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => break,
                            _ => {
                                return Err(Error::InvalidConfig(
                                    "expected `,` or `}` in region object".to_string(),
                                ));
                            }
                        }
                    }
                }
                self.expect_byte(b'}')?;
                let chrom = chrom.ok_or_else(|| {
                    Error::InvalidConfig("region object missing `chrom`".to_string())
                })?;
                let start = start.ok_or_else(|| {
                    Error::InvalidConfig("region object missing `start`".to_string())
                })?;
                let end = end.ok_or_else(|| {
                    Error::InvalidConfig("region object missing `end`".to_string())
                })?;
                regions.push(Region { chrom, start, end });
                self.skip_ws();
                match self.peek() {
                    Some(b',') => self.pos += 1,
                    Some(b']') => break,
                    _ => {
                        return Err(Error::InvalidConfig(
                            "expected `,` or `]` in `regions` array".to_string(),
                        ));
                    }
                }
            }
        }
        self.expect_byte(b']')?;
        Ok(regions)
    }
}

/// Format an [`Error`] as canonical ADR-0010 JSON (PHI-safe).
pub fn format_error_json(err: &Error) -> String {
    let mut s = String::from("{\"exitCode\":");
    s.push_str(&err.exit_code().to_string());
    s.push_str(",\"kind\":\"");
    s.push_str(err.kind_name());
    s.push_str("\",\"message\":\"");
    for ch in err.to_string().chars() {
        match ch {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            c => s.push(c),
        }
    }
    s.push('"');
    if let Some(rec) = err.record_index() {
        s.push_str(",\"record\":");
        s.push_str(&rec.to_string());
    }
    s.push('}');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::{reg2bin, ReferenceSeq};

    fn sample_filter_bam() -> Vec<u8> {
        let header = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@SQ\tSN:chr2\tLN:1000\n";
        let refs = vec![
            ReferenceSeq {
                name: "chr1".to_string(),
                length: 1000,
            },
            ReferenceSeq {
                name: "chr2".to_string(),
                length: 1000,
            },
        ];
        let mut w = BamWriter::new(Vec::new(), header.as_bytes(), &refs, 6).unwrap();
        let cigar = [4u32 << 4]; // 4M
        let seq = [0x12u8, 0x48u8];
        let qual = [30u8, 30, 30, 30];

        // rec 0: chr1:100..104, primary, mapq=60, tags RG + OQ
        w.write_record_parts(&BamRecordWriteRef {
            ref_id: 0,
            pos: 100,
            mapq: 60,
            bin: reg2bin(100, 104),
            flag: 99,
            next_ref_id: 0,
            next_pos: 200,
            tlen: 104,
            read_name: b"r_pass",
            cigar: &cigar,
            l_seq: 4,
            seq_packed: &seq,
            qual: &qual,
            aux: b"RGZrg1\0OQZIIII\0",
        })
        .unwrap();

        // rec 1: chr1:150..154, duplicate (0x400), mapq=60
        w.write_record_parts(&BamRecordWriteRef {
            ref_id: 0,
            pos: 150,
            mapq: 60,
            bin: reg2bin(150, 154),
            flag: 99 | 0x400,
            next_ref_id: 0,
            next_pos: 250,
            tlen: 104,
            read_name: b"r_dup",
            cigar: &cigar,
            l_seq: 4,
            seq_packed: &seq,
            qual: &qual,
            aux: b"",
        })
        .unwrap();

        // rec 2: chr2:500..504, mapq=255 (unavailable sentinel)
        w.write_record_parts(&BamRecordWriteRef {
            ref_id: 1,
            pos: 500,
            mapq: 255,
            bin: reg2bin(500, 504),
            flag: 0,
            next_ref_id: -1,
            next_pos: -1,
            tlen: 0,
            read_name: b"r_mq255",
            cigar: &cigar,
            l_seq: 4,
            seq_packed: &seq,
            qual: &qual,
            aux: b"",
        })
        .unwrap();

        w.finish().unwrap()
    }

    fn collect_names(bam: &[u8]) -> Vec<String> {
        let mut reader = BamReader::new(bam, Limits::default()).unwrap();
        let mut rec = BamRecordBuf::new();
        let mut out = Vec::new();
        while reader.next_record(&mut rec).unwrap() {
            out.push(String::from_utf8(rec.read_name_bytes().to_vec()).unwrap());
        }
        assert!(reader.finish(true).unwrap());
        out
    }

    #[test]
    fn filters_flags_mapq_regions_tags_and_matches_streaming_chunk_invariance() {
        let bam = sample_filter_bam();

        // Exclude duplicates (0x400) + minMapq 20 (drops mapq=255 sentinel too) + strip OQ.
        let cfg = parse_config(
            br#"{"excludeFlags":1024,"minMapq":20,"regions":[{"chrom":"chr1","start":90,"end":105}],"stripTags":["OQ"]}"#,
        )
        .unwrap();
        let out_sync = filter_to_vec(bam.as_slice(), &cfg, Limits::default()).unwrap();
        assert_eq!(collect_names(&out_sync), vec!["r_pass"]);

        let mut reader = BamReader::new(out_sync.as_slice(), Limits::default()).unwrap();
        let mut rec = BamRecordBuf::new();
        assert!(reader.next_record(&mut rec).unwrap());
        assert_eq!(rec.aux_bytes(), b"RGZrg1\0");

        // Exact streaming chunk-size invariance across 1 B, 7 B, 67 B, 4096 B.
        for chunk_size in [1usize, 7, 67, 4096] {
            let mut stream = BamFilterStream::new(cfg.clone(), Limits::default()).unwrap();
            let mut out_stream = Vec::new();
            for chunk in bam.chunks(chunk_size) {
                stream.push(chunk, &mut out_stream).unwrap();
            }
            stream.finish(&mut out_stream).unwrap();
            assert_eq!(out_stream, out_sync, "chunk_size={chunk_size}");
        }

        // Silent UCSC vs Ensembl contig naming mismatch fails closed with exit 2.
        let bad_cfg = parse_config(br#"{"regions":[{"chrom":"1","start":90,"end":105}]}"#).unwrap();
        let err = filter_to_vec(bam.as_slice(), &bad_cfg, Limits::default()).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.kind_name(), "chrom_naming_mismatch");
    }

    #[test]
    fn rejects_invalid_configs() {
        assert_eq!(
            parse_config(br#"{"stripTags":["OQ"],"keepTags":["RG"]}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"regions":[{"chrom":"chr1","start":10,"end":10}]}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"stripTags":["BAD"]}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
    }
}
