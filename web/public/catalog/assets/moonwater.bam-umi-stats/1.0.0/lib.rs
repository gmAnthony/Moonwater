//! Moonwater Microtool: `moonwater.bam-umi-stats`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-umi-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional streaming format adapter (ADR-0019 Phase 2B / ADR-0012 / ADR-0004)
//! Dependencies: `moonwater-bamio` (internal; reuses ADR-0004 pure-Rust `flate2` / `miniz_oxide` + `crc32fast`, 0 new external crates)
//! Data-flow: `O(targets)-bounded-state`; inputs `alignments` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `moderate`). Pass 256 KiB `BufReader` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::Read;

pub use moonwater_bamio::BGZF_EOF_BLOCK;
use moonwater_bamio::{
    AuxValue, BamError, BamReader, BamRecordBuf, Limits as BamLimits, PushBamDecoder, PushBamError,
    DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_REFERENCES,
    DEFAULT_MAX_REF_NAME_BYTES, DEFAULT_THREADS, FLAG_QC_FAIL, FLAG_REVERSE, FLAG_SECONDARY,
    FLAG_SUPPLEMENTARY, FLAG_UNMAPPED,
};

/// Default maximum distinct UMI families tracked in native CLI execution.
pub const DEFAULT_MAX_FAMILIES: usize = 5_000_000;

/// Auxiliary SAMv1 string tag (`Z`) inspected for UMI barcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UmiTag {
    /// SAMtags raw UMI sequence (`RX:Z:`).
    Rx,
    /// SAMtags molecular identifier (`MI:Z:`).
    Mi,
    /// Prefer `MI:Z:` when present and non-empty, otherwise fall back to `RX:Z:`.
    Auto,
}

impl UmiTag {
    pub const fn as_str(self) -> &'static str {
        match self {
            UmiTag::Rx => "RX",
            UmiTag::Mi => "MI",
            UmiTag::Auto => "auto",
        }
    }
}

/// Grouping key strategy for UMI families.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    /// Group strictly by exact UMI tag bytes (standard for `MI:Z:` or single-locus `RX:Z:`).
    TagOnly,
    /// Group by `(ref_id, pos, is_reverse, tag)` (standard for coordinate-sorted raw `RX:Z:`).
    CoordAndTag,
}

impl GroupBy {
    pub const fn as_str(self) -> &'static str {
        match self {
            GroupBy::TagOnly => "tag_only",
            GroupBy::CoordAndTag => "coord_and_tag",
        }
    }
}

/// Scientific configuration for `moonwater.bam-umi-stats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Which SAMv1 `Z` auxiliary tag to read (`RX`, `MI`, or `auto`).
    pub umi_tag: UmiTag,
    /// Family grouping key (`tag_only` or `coord_and_tag`).
    pub group_by: GroupBy,
    /// When `true` (default), exclude secondary (`0x100`), QC-fail (`0x200`), and
    /// supplementary (`0x800`) alignments while retaining PCR duplicates (`0x400`).
    pub primary_only: bool,
    /// When `true`, exclude unmapped (`0x4`) alignments before UMI counting.
    pub exclude_unmapped: bool,
    /// Minimum MAPQ (`0..=255`; when `> 0`, SAMv1 unavailable sentinel `255` is excluded).
    pub min_mapq: u8,
    /// When `true`, fail closed (`missing_bgzf_eof`, exit 2) if 28-byte BGZF EOF is absent.
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            umi_tag: UmiTag::Rx,
            group_by: GroupBy::TagOnly,
            primary_only: true,
            exclude_unmapped: false,
            min_mapq: 0,
            require_bgzf_eof: false,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Never alter valid scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BAM bytes permitted.
    pub max_decompressed_bytes: u64,
    /// Maximum distinct UMI family keys permitted in memory.
    pub max_families: usize,
    /// Explicit worker threads (`>= 1`) for deterministic parallel BGZF inflation.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_families: DEFAULT_MAX_FAMILIES,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Limits {
    pub const fn new(max_decompressed_bytes: u64, max_families: usize) -> Self {
        Self {
            max_decompressed_bytes,
            max_families,
            threads: DEFAULT_THREADS,
        }
    }

    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    fn to_bamio(self) -> BamLimits {
        BamLimits {
            max_decompressed_bytes: self.max_decompressed_bytes,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            threads: self.threads,
        }
    }
}

/// One sparse bucket in the family-size histogram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FamilySizeBucket {
    pub family_size: u64,
    pub family_count: u64,
    pub read_count: u64,
}

/// Exact UMI family-size and duplex QC summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BamUmiStats {
    pub bgzf_eof_present: bool,
    pub distinct_families: u64,
    pub duplex_families: u64,
    pub duplication_rate: Option<String>,
    pub eligible_records: u64,
    pub family_size_histogram: Vec<FamilySizeBucket>,
    pub max_family_size: Option<u64>,
    pub mean_family_size: Option<String>,
    pub median_family_size: Option<String>,
    pub min_family_size: Option<u64>,
    pub multi_read_families: u64,
    pub singleton_families: u64,
    pub singleton_rate: Option<String>,
    pub skipped_records: u64,
    pub tagged_rate: Option<String>,
    pub tagged_records: u64,
    pub total_records: u64,
    pub untagged_records: u64,
}

impl BamUmiStats {
    /// Serialize to canonical deterministic JSON (lexicographically sorted keys, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut s = String::with_capacity(512 + self.family_size_histogram.len() * 48);
        s.push('{');
        s.push_str(&format!("\"bgzfEofPresent\":{},", self.bgzf_eof_present));
        s.push_str(&format!("\"distinctFamilies\":{},", self.distinct_families));
        s.push_str(&format!("\"duplexFamilies\":{},", self.duplex_families));
        s.push_str("\"duplicationRate\":");
        push_opt_str(&mut s, self.duplication_rate.as_deref());
        s.push(',');
        s.push_str(&format!("\"eligibleRecords\":{},", self.eligible_records));
        s.push_str("\"familySizeHistogram\":[");
        for (i, b) in self.family_size_histogram.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&format!(
                "{{\"familyCount\":{},\"familySize\":{},\"readCount\":{}}}",
                b.family_count, b.family_size, b.read_count
            ));
        }
        s.push_str("],");
        s.push_str("\"maxFamilySize\":");
        push_opt_u64(&mut s, self.max_family_size);
        s.push(',');
        s.push_str("\"meanFamilySize\":");
        push_opt_str(&mut s, self.mean_family_size.as_deref());
        s.push(',');
        s.push_str("\"medianFamilySize\":");
        push_opt_str(&mut s, self.median_family_size.as_deref());
        s.push(',');
        s.push_str("\"minFamilySize\":");
        push_opt_u64(&mut s, self.min_family_size);
        s.push(',');
        s.push_str(&format!(
            "\"multiReadFamilies\":{},",
            self.multi_read_families
        ));
        s.push_str(&format!(
            "\"singletonFamilies\":{},",
            self.singleton_families
        ));
        s.push_str("\"singletonRate\":");
        push_opt_str(&mut s, self.singleton_rate.as_deref());
        s.push(',');
        s.push_str(&format!("\"skippedRecords\":{},", self.skipped_records));
        s.push_str("\"taggedRate\":");
        push_opt_str(&mut s, self.tagged_rate.as_deref());
        s.push(',');
        s.push_str(&format!("\"taggedRecords\":{},", self.tagged_records));
        s.push_str(&format!("\"totalRecords\":{},", self.total_records));
        s.push_str(&format!("\"untaggedRecords\":{}", self.untagged_records));
        s.push('}');
        s.into_bytes()
    }
}

fn push_opt_str(out: &mut String, val: Option<&str>) {
    match val {
        Some(v) => {
            out.push('"');
            out.push_str(v);
            out.push('"');
        }
        None => out.push_str("null"),
    }
}

fn push_opt_u64(out: &mut String, val: Option<u64>) {
    match val {
        Some(v) => out.push_str(&v.to_string()),
        None => out.push_str("null"),
    }
}

/// Structured error returned by `moonwater.bam-umi-stats`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    Bam(BamError),
    TooManyFamilies { limit: usize },
    Overflow,
}

impl Error {
    pub fn is_limit(&self) -> bool {
        match self {
            Error::TooManyFamilies { .. } | Error::Overflow => true,
            Error::Bam(err) => err.is_limit(),
            Error::InvalidConfig(_) => false,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::TooManyFamilies { .. } => "too_many_families",
            Error::Overflow => "integer_overflow",
            Error::Bam(err) => err.kind_name(),
        }
    }

    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::Bam(err) => err.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Bam(err) => write!(f, "{err}"),
            Error::TooManyFamilies { limit } => {
                write!(
                    f,
                    "distinct UMI families exceeded max_families limit ({limit})"
                )
            }
            Error::Overflow => write!(f, "exact integer counter overflow"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Bam(err) => Some(err),
            _ => None,
        }
    }
}

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        Error::Bam(err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FamilyKey {
    ref_id: i32,
    pos: i32,
    is_reverse: bool,
    tag: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DuplexStemKey {
    ref_id: i32,
    pos: i32,
    /// Kind discriminant: 0 = MI `<stem>/A|B`, 1 = RX `<u1>-<u2>`
    kind: u8,
    stem: Vec<u8>,
}

/// Exact 6-decimal round-half-to-even formatting for `num / den` (`den > 0`).
pub fn format_ratio_6dp(num: u128, den: u128) -> String {
    debug_assert!(den > 0);
    let scaled = num * 1_000_000u128;
    let mut q = scaled / den;
    let r = scaled % den;
    let twice_r = r * 2;
    if twice_r > den || (twice_r == den && (q & 1) == 1) {
        q += 1;
    }
    format!("{}.{:06}", q / 1_000_000, q % 1_000_000)
}

/// Extract duplex molecule stem and strand bit (`1` = A, `2` = B) from a non-empty UMI tag.
fn classify_duplex_stem(tag: &[u8]) -> Option<(u8, Vec<u8>, u8)> {
    // 1. SAMtags / fgbio `MI` duplex suffix `<stem>/A` or `<stem>/B`.
    if tag.len() >= 3 && tag[tag.len() - 2] == b'/' {
        let last = tag[tag.len() - 1];
        if last == b'A' || last == b'B' {
            let strand_bit = if last == b'A' { 1u8 } else { 2u8 };
            return Some((0u8, tag[..tag.len() - 2].to_vec(), strand_bit));
        }
    }
    // 2. SAMtags duplex `RX` pair `<u1>-<u2>` with exactly one `'-'` and `u1 != u2`.
    let mut dash_idx = None;
    for (idx, &b) in tag.iter().enumerate() {
        if b == b'-' {
            if dash_idx.is_some() {
                return None;
            }
            dash_idx = Some(idx);
        }
    }
    if let Some(d) = dash_idx {
        let u1 = &tag[..d];
        let u2 = &tag[d + 1..];
        if !u1.is_empty() && !u2.is_empty() && u1 != u2 {
            let mut canonical = Vec::with_capacity(tag.len());
            let strand_bit = if u1 < u2 {
                canonical.extend_from_slice(u1);
                canonical.push(b'-');
                canonical.extend_from_slice(u2);
                1u8
            } else {
                canonical.extend_from_slice(u2);
                canonical.push(b'-');
                canonical.extend_from_slice(u1);
                2u8
            };
            return Some((1u8, canonical, strand_bit));
        }
    }
    None
}

struct UmiAccumulator {
    config: Config,
    max_families: usize,
    total_records: u64,
    eligible_records: u64,
    skipped_records: u64,
    tagged_records: u64,
    untagged_records: u64,
    families: HashMap<FamilyKey, u64>,
    duplex_strands: HashMap<DuplexStemKey, u8>,
}

impl UmiAccumulator {
    fn new(config: Config, max_families: usize) -> Self {
        Self {
            config,
            max_families,
            total_records: 0,
            eligible_records: 0,
            skipped_records: 0,
            tagged_records: 0,
            untagged_records: 0,
            families: HashMap::new(),
            duplex_strands: HashMap::new(),
        }
    }

    fn observe_record(&mut self, rec: &BamRecordBuf) -> Result<(), Error> {
        self.total_records = self.total_records.checked_add(1).ok_or(Error::Overflow)?;
        let flag = rec.flag();

        // Eligibility filter: primaryOnly excludes 0x100 | 0x200 | 0x800 (retaining 0x400 duplicates!).
        if self.config.primary_only
            && (flag & (FLAG_SECONDARY | FLAG_QC_FAIL | FLAG_SUPPLEMENTARY)) != 0
        {
            self.skipped_records += 1;
            return Ok(());
        }
        if self.config.exclude_unmapped && (flag & FLAG_UNMAPPED) != 0 {
            self.skipped_records += 1;
            return Ok(());
        }
        let mapq = rec.mapq();
        if self.config.min_mapq > 0 && (mapq == 255 || mapq < self.config.min_mapq) {
            self.skipped_records += 1;
            return Ok(());
        }

        self.eligible_records += 1;

        // Extract configured Z string tag in a single aux scan.
        let mut rx_val: Option<&[u8]> = None;
        let mut mi_val: Option<&[u8]> = None;
        for field_res in rec.aux_iter() {
            let field = field_res?;
            if let AuxValue::String(bytes) = field.value {
                if !bytes.is_empty() {
                    if field.tag == *b"MI" {
                        mi_val = Some(bytes);
                    } else if field.tag == *b"RX" {
                        rx_val = Some(bytes);
                    }
                }
            }
        }

        let tag_bytes = match self.config.umi_tag {
            UmiTag::Rx => rx_val,
            UmiTag::Mi => mi_val,
            UmiTag::Auto => mi_val.or(rx_val),
        };

        let Some(tag) = tag_bytes else {
            self.untagged_records += 1;
            return Ok(());
        };

        self.tagged_records += 1;

        let (ref_id, pos, is_reverse) = match self.config.group_by {
            GroupBy::TagOnly => (-1, -1, false),
            GroupBy::CoordAndTag => {
                if (flag & FLAG_UNMAPPED) != 0 {
                    (-1, -1, false)
                } else {
                    (rec.ref_id(), rec.pos(), (flag & FLAG_REVERSE) != 0)
                }
            }
        };

        let key = FamilyKey {
            ref_id,
            pos,
            is_reverse,
            tag: tag.to_vec(),
        };
        if let Some(count) = self.families.get_mut(&key) {
            *count = count.checked_add(1).ok_or(Error::Overflow)?;
        } else {
            if self.families.len() >= self.max_families {
                return Err(Error::TooManyFamilies {
                    limit: self.max_families,
                });
            }
            self.families.insert(key, 1);
        }

        if let Some((kind, stem, strand_bit)) = classify_duplex_stem(tag) {
            let duplex_key = DuplexStemKey {
                ref_id,
                pos,
                kind,
                stem,
            };
            let entry = self.duplex_strands.entry(duplex_key).or_insert(0);
            *entry |= strand_bit;
        }

        Ok(())
    }

    fn finish(self, bgzf_eof_present: bool) -> BamUmiStats {
        let mut hist: BTreeMap<u64, u64> = BTreeMap::new();
        for &size in self.families.values() {
            *hist.entry(size).or_insert(0) += 1;
        }

        let distinct_families = self.families.len() as u64;
        let singleton_families = hist.get(&1).copied().unwrap_or(0);
        let multi_read_families = distinct_families - singleton_families;
        let duplex_families = self
            .duplex_strands
            .values()
            .filter(|&&mask| mask == 0b11)
            .count() as u64;

        let min_family_size = hist.keys().next().copied();
        let max_family_size = hist.keys().next_back().copied();

        let mean_family_size = if distinct_families > 0 {
            Some(format_ratio_6dp(
                u128::from(self.tagged_records),
                u128::from(distinct_families),
            ))
        } else {
            None
        };

        let median_family_size = compute_median_6dp(&hist, distinct_families);

        let duplication_rate = if self.tagged_records > 0 {
            Some(format_ratio_6dp(
                u128::from(self.tagged_records - distinct_families),
                u128::from(self.tagged_records),
            ))
        } else {
            None
        };

        let singleton_rate = if distinct_families > 0 {
            Some(format_ratio_6dp(
                u128::from(singleton_families),
                u128::from(distinct_families),
            ))
        } else {
            None
        };

        let tagged_rate = if self.eligible_records > 0 {
            Some(format_ratio_6dp(
                u128::from(self.tagged_records),
                u128::from(self.eligible_records),
            ))
        } else {
            None
        };

        let family_size_histogram = hist
            .into_iter()
            .map(|(family_size, family_count)| FamilySizeBucket {
                family_size,
                family_count,
                read_count: family_size * family_count,
            })
            .collect();

        BamUmiStats {
            bgzf_eof_present,
            distinct_families,
            duplex_families,
            duplication_rate,
            eligible_records: self.eligible_records,
            family_size_histogram,
            max_family_size,
            mean_family_size,
            median_family_size,
            min_family_size,
            multi_read_families,
            singleton_families,
            singleton_rate,
            skipped_records: self.skipped_records,
            tagged_rate,
            tagged_records: self.tagged_records,
            total_records: self.total_records,
            untagged_records: self.untagged_records,
        }
    }
}

fn nth_from_hist(hist: &BTreeMap<u64, u64>, target_idx: u64) -> u64 {
    let mut seen: u64 = 0;
    for (&size, &count) in hist {
        seen += count;
        if target_idx < seen {
            return size;
        }
    }
    unreachable!("target_idx always < total families")
}

fn compute_median_6dp(hist: &BTreeMap<u64, u64>, total: u64) -> Option<String> {
    if total == 0 {
        return None;
    }
    if (total & 1) == 1 {
        let m = nth_from_hist(hist, total / 2);
        Some(format!("{m}.000000"))
    } else {
        let m1 = nth_from_hist(hist, total / 2 - 1);
        let m2 = nth_from_hist(hist, total / 2);
        let sum = u128::from(m1) + u128::from(m2);
        if (sum & 1) == 0 {
            Some(format!("{}.000000", sum / 2))
        } else {
            Some(format!("{}.500000", sum / 2))
        }
    }
}

fn map_push_error(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(b) => Error::Bam(b),
        PushBamError::Callback(e) => e,
    }
}

/// Push-based streaming session (`moonwater-stream-v1`) for `moonwater.bam-umi-stats`.
pub struct BamUmiStatsStream {
    decoder: PushBamDecoder,
    acc: UmiAccumulator,
}

impl BamUmiStatsStream {
    pub fn new(config: Config, limits: Limits) -> Self {
        let require_eof = config.require_bgzf_eof;
        Self {
            decoder: PushBamDecoder::with_require_bgzf_eof(limits.to_bamio(), require_eof),
            acc: UmiAccumulator::new(config, limits.max_families),
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let acc = &mut self.acc;
        self.decoder
            .push(chunk, &mut |_header, rec| acc.observe_record(rec))
            .map_err(map_push_error)
    }

    pub fn finish(mut self) -> Result<BamUmiStats, Error> {
        let acc = &mut self.acc;
        let (_header, bgzf_eof_present) = self
            .decoder
            .finish(&mut |_header, rec| acc.observe_record(rec))
            .map_err(map_push_error)?;
        Ok(self.acc.finish(bgzf_eof_present))
    }
}

/// Stream-analyze a BGZF/gzip SAMv1 BAM stream and compute exact UMI family-size QC stats.
pub fn analyze<R: Read>(reader: R, config: &Config, limits: Limits) -> Result<BamUmiStats, Error> {
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let mut bam = BamReader::new(reader, limits.to_bamio())?;
    let mut rec = BamRecordBuf::default();
    let mut acc = UmiAccumulator::new(config.clone(), limits.max_families);
    while bam.next_record(&mut rec)? {
        acc.observe_record(&rec)?;
    }
    let bgzf_eof_present = bam.finish(config.require_bgzf_eof)?;
    Ok(acc.finish(bgzf_eof_present))
}

/// Parse strict scientific configuration JSON for `moonwater.bam-umi-stats`.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    let mut cfg = Config::default();
    if p.peek() == Some('}') {
        p.i += 1;
        p.skip_ws();
        if p.i != p.s.len() {
            return Err(Error::InvalidConfig(
                "unexpected trailing content after JSON object".to_string(),
            ));
        }
        return Ok(cfg);
    }

    let mut seen_tag = false;
    let mut seen_group = false;
    let mut seen_primary = false;
    let mut seen_unmapped = false;
    let mut seen_mapq = false;
    let mut seen_eof = false;

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "umiTag" => {
                if seen_tag {
                    return Err(Error::InvalidConfig("duplicate field `umiTag`".to_string()));
                }
                seen_tag = true;
                let v = p.parse_string()?;
                cfg.umi_tag = match v.as_str() {
                    "RX" => UmiTag::Rx,
                    "MI" => UmiTag::Mi,
                    "auto" => UmiTag::Auto,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "invalid `umiTag` `{other}`; expected `RX`, `MI`, or `auto`"
                        )));
                    }
                };
            }
            "groupBy" => {
                if seen_group {
                    return Err(Error::InvalidConfig(
                        "duplicate field `groupBy`".to_string(),
                    ));
                }
                seen_group = true;
                let v = p.parse_string()?;
                cfg.group_by = match v.as_str() {
                    "tag_only" => GroupBy::TagOnly,
                    "coord_and_tag" => GroupBy::CoordAndTag,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "invalid `groupBy` `{other}`; expected `tag_only` or `coord_and_tag`"
                        )));
                    }
                };
            }
            "primaryOnly" => {
                if seen_primary {
                    return Err(Error::InvalidConfig(
                        "duplicate field `primaryOnly`".to_string(),
                    ));
                }
                seen_primary = true;
                cfg.primary_only = p.parse_bool()?;
            }
            "excludeUnmapped" => {
                if seen_unmapped {
                    return Err(Error::InvalidConfig(
                        "duplicate field `excludeUnmapped`".to_string(),
                    ));
                }
                seen_unmapped = true;
                cfg.exclude_unmapped = p.parse_bool()?;
            }
            "minMapq" => {
                if seen_mapq {
                    return Err(Error::InvalidConfig(
                        "duplicate field `minMapq`".to_string(),
                    ));
                }
                seen_mapq = true;
                let v = p.parse_u64()?;
                cfg.min_mapq = u8::try_from(v).map_err(|_| {
                    Error::InvalidConfig(format!("minMapq must be 0..=255, got {v}"))
                })?;
            }
            "requireBgzfEof" => {
                if seen_eof {
                    return Err(Error::InvalidConfig(
                        "duplicate field `requireBgzfEof`".to_string(),
                    ));
                }
                seen_eof = true;
                cfg.require_bgzf_eof = p.parse_bool()?;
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
    Ok(cfg)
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
        if self.s[self.i..].starts_with("true") {
            self.i += 4;
            Ok(true)
        } else if self.s[self.i..].starts_with("false") {
            self.i += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(
                "expected boolean (`true` or `false`) in JSON config".to_string(),
            ))
        }
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        let start = self.i;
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
        let raw = &self.s[start..self.i];
        if raw.len() > 1 && raw.starts_with('0') {
            return Err(Error::InvalidConfig(
                "leading zeros are not valid in JSON integers".to_string(),
            ));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(Error::InvalidConfig(
                "expected integer (not floating-point number) in JSON config".to_string(),
            ));
        }
        raw.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("integer `{raw}` out of u64 range")))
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

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::{reg2bin, BamRecordWriteRef, BamWriter, ReferenceSeq};

    fn make_aux_z(tag: [u8; 2], val: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(3 + val.len() + 1);
        out.extend_from_slice(&tag);
        out.push(b'Z');
        out.extend_from_slice(val);
        out.push(0);
        out
    }

    fn build_test_bam() -> Vec<u8> {
        let mut buf = Vec::new();
        let header_text = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:100000\n";
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 100_000,
        }];
        let mut writer = BamWriter::new(&mut buf, header_text, &refs, 6).unwrap();

        let cigar = [4u32 << 4]; // 4M
        let seq = [0x12u8, 0x48u8]; // ACGT
        let qual = [35u8; 4];

        // 3 reads in MI=1/A, RX=AAAA-TTTT (includes two 0x400 duplicates -> MUST be kept!)
        let aux_1a = [make_aux_z(*b"RX", b"AAAA-TTTT"), make_aux_z(*b"MI", b"1/A")].concat();
        for (idx, flag) in [(0, 0u16), (1, 0x400u16), (2, 0x400u16)] {
            let qn = format!("r1a_{idx}");
            writer
                .write_record_parts(&BamRecordWriteRef {
                    ref_id: 0,
                    pos: 100,
                    bin: reg2bin(100, 104),
                    mapq: 60,
                    flag,
                    next_ref_id: -1,
                    next_pos: -1,
                    tlen: 0,
                    read_name: qn.as_bytes(),
                    cigar: &cigar,
                    seq_packed: &seq,
                    l_seq: 4,
                    qual: &qual,
                    aux: &aux_1a,
                })
                .unwrap();
        }
        // 2 reads on opposite strand MI=1/B, RX=TTTT-AAAA -> completes duplex molecule 1!
        let aux_1b = [make_aux_z(*b"RX", b"TTTT-AAAA"), make_aux_z(*b"MI", b"1/B")].concat();
        for idx in 0..2 {
            let qn = format!("r1b_{idx}");
            writer
                .write_record_parts(&BamRecordWriteRef {
                    ref_id: 0,
                    pos: 100,
                    bin: reg2bin(100, 104),
                    mapq: 60,
                    flag: FLAG_REVERSE,
                    next_ref_id: -1,
                    next_pos: -1,
                    tlen: 0,
                    read_name: qn.as_bytes(),
                    cigar: &cigar,
                    seq_packed: &seq,
                    l_seq: 4,
                    qual: &qual,
                    aux: &aux_1b,
                })
                .unwrap();
        }
        // 1 singleton read MI=2/A, RX=CCCC-GGGG at pos 200
        let aux_2a = [make_aux_z(*b"RX", b"CCCC-GGGG"), make_aux_z(*b"MI", b"2/A")].concat();
        writer
            .write_record_parts(&BamRecordWriteRef {
                ref_id: 0,
                pos: 200,
                bin: reg2bin(200, 204),
                mapq: 60,
                flag: 0,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: b"r2a_0",
                cigar: &cigar,
                seq_packed: &seq,
                l_seq: 4,
                qual: &qual,
                aux: &aux_2a,
            })
            .unwrap();
        // 1 untagged primary read
        writer
            .write_record_parts(&BamRecordWriteRef {
                ref_id: 0,
                pos: 300,
                bin: reg2bin(300, 304),
                mapq: 60,
                flag: 0,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: b"r_untagged",
                cigar: &cigar,
                seq_packed: &seq,
                l_seq: 4,
                qual: &qual,
                aux: &[],
            })
            .unwrap();
        // 1 secondary read (skipped under primaryOnly=true)
        writer
            .write_record_parts(&BamRecordWriteRef {
                ref_id: 0,
                pos: 100,
                bin: reg2bin(100, 104),
                mapq: 60,
                flag: FLAG_SECONDARY,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: b"r_sec",
                cigar: &cigar,
                seq_packed: &seq,
                l_seq: 4,
                qual: &qual,
                aux: &aux_1a,
            })
            .unwrap();
        writer.finish().unwrap();
        buf
    }

    #[test]
    fn exact_mi_rx_duplex_stats_and_stream_parity() {
        let bam = build_test_bam();
        let cfg = Config {
            umi_tag: UmiTag::Mi,
            group_by: GroupBy::TagOnly,
            ..Config::default()
        };
        let stats = analyze(&bam[..], &cfg, Limits::default()).unwrap();
        assert_eq!(stats.total_records, 8);
        assert_eq!(stats.eligible_records, 7);
        assert_eq!(stats.skipped_records, 1);
        assert_eq!(stats.tagged_records, 6);
        assert_eq!(stats.untagged_records, 1);
        assert_eq!(stats.distinct_families, 3);
        assert_eq!(stats.singleton_families, 1);
        assert_eq!(stats.multi_read_families, 2);
        assert_eq!(stats.duplex_families, 1);
        assert_eq!(stats.min_family_size, Some(1));
        assert_eq!(stats.max_family_size, Some(3));
        assert_eq!(stats.mean_family_size.as_deref(), Some("2.000000"));
        assert_eq!(stats.median_family_size.as_deref(), Some("2.000000"));
        assert_eq!(stats.duplication_rate.as_deref(), Some("0.500000"));
        assert_eq!(stats.singleton_rate.as_deref(), Some("0.333333"));
        assert!(stats.bgzf_eof_present);

        // RX coord_and_tag should also find 1 duplex molecule at pos 100 (AAAA-TTTT fwd + TTTT-AAAA rev)!
        let rx_cfg = Config {
            umi_tag: UmiTag::Rx,
            group_by: GroupBy::CoordAndTag,
            ..Config::default()
        };
        let rx_stats = analyze(&bam[..], &rx_cfg, Limits::default()).unwrap();
        assert_eq!(rx_stats.distinct_families, 3);
        assert_eq!(rx_stats.duplex_families, 1);

        // Parallel BGZF and 7-byte push-streaming parity.
        let par_stats = analyze(&bam[..], &cfg, Limits::default().with_threads(4)).unwrap();
        assert_eq!(par_stats.to_canonical_json(), stats.to_canonical_json());

        let mut stream = BamUmiStatsStream::new(cfg, Limits::default());
        for chunk in bam.chunks(7) {
            stream.push(chunk).unwrap();
        }
        let s_stats = stream.finish().unwrap();
        assert_eq!(s_stats.to_canonical_json(), stats.to_canonical_json());
    }

    #[test]
    fn enforces_max_families_and_config_validation() {
        let bam = build_test_bam();
        let err = analyze(&bam[..], &Config::default(), Limits::new(1024 * 1024, 2)).unwrap_err();
        assert!(matches!(err, Error::TooManyFamilies { limit: 2 }));
        assert!(err.is_limit());

        assert!(parse_config(b"{}").is_ok());
        assert!(parse_config(br#"{"umiTag":"bad"}"#).is_err());
        assert!(parse_config(br#"{"groupBy":"bad"}"#).is_err());
        assert!(parse_config(br#"{"minMapq":256}"#).is_err());
    }
}
