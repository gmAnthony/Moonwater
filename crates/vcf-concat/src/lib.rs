//! Moonwater Microtool: `moonwater.vcf-concat`
//! Version: `0.1.0`
//! Contract: `specs/tools/vcf-concat-v1.md` (ADR-0033)
//! License: `MIT OR Apache-2.0`
//! Classification: Zero-dependency scientific core (`moonwater-vcfio` only,
//! `#![forbid(unsafe_code)]`, 0 external crates, 0 WASM host imports).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Single-pass variadic streaming plain-text VCF 4.x shard concatenator
//! (`moonwater-stream-v2`). Emits shard #1's header verbatim without buffering
//! subsequent shards, verifies identical `#CHROM` sample columns across all
//! shards, detects conflicting `##INFO`/`##FORMAT` `Type`/`Number` definitions
//! under `headerPolicy="strict"`, and enforces contiguous non-overlapping
//! chromosome/position boundaries under `allowOverlaps=false`.
//!
//! ```
//! use moonwater_vcf_concat::{concat_slices, Config, Limits};
//!
//! let shard1 = concat!(
//!     "##fileformat=VCFv4.2\n",
//!     "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
//!     "chr1\t100\t.\tA\tG\t50\tPASS\t.\n",
//! ).as_bytes();
//! let shard2 = concat!(
//!     "##fileformat=VCFv4.2\n",
//!     "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
//!     "chr1\t200\t.\tC\tT\t60\tPASS\t.\n",
//! ).as_bytes();
//! let out = concat_slices(&[shard1, shard2], &Config::default(), Limits::default()).unwrap();
//! assert_eq!(
//!     out,
//!     concat!(
//!         "##fileformat=VCFv4.2\n",
//!         "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
//!         "chr1\t100\t.\tA\tG\t50\tPASS\t.\n",
//!         "chr1\t200\t.\tC\tT\t60\tPASS\t.\n",
//!     ).as_bytes()
//! );
//! ```

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;

pub use moonwater_vcfio::Limits;
use moonwater_vcfio::{ErrorKind as VcfErrorKind, PushVcfDecoder, PushVcfError, VcfHeader};

/// Default upper bound on the number of input shards per concatenation session.
pub const DEFAULT_MAX_ITEMS: usize = 100_000;

/// Header validation policy across shards `2..N`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeaderPolicy {
    /// Emit shard #1's header verbatim; require identical `#CHROM` column count
    /// and ordered sample list, and reject conflicting `Type`/`Number` on shared
    /// `##INFO` / `##FORMAT` IDs.
    #[default]
    Strict,
    /// Emit shard #1's header verbatim; require identical `#CHROM` column count
    /// and ordered sample list only (`bcftools concat` fast path).
    First,
}

/// Scientific configuration (`schema.moonwater.vcf-concat.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub header_policy: HeaderPolicy,
    pub allow_overlaps: bool,
    pub allow_duplicate_positions: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            header_policy: HeaderPolicy::Strict,
            allow_overlaps: false,
            allow_duplicate_positions: true,
        }
    }
}

/// Structured errors for `moonwater.vcf-concat` (`specs/tools/vcf-concat-v1.md` §6).
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    TooFewInputItems,
    UnterminatedStreamItem,
    TooManyItems {
        limit: usize,
    },
    VcfIo {
        shard: usize,
        err: moonwater_vcfio::Error,
    },
    SampleHeaderMismatch {
        shard: usize,
        detail: String,
    },
    HeaderDefinitionConflict {
        shard: usize,
        detail: String,
    },
    OverlappingShards {
        shard: usize,
        detail: String,
    },
    TooManyRecords {
        limit: usize,
    },
    Io(io::Error),
}

impl Error {
    /// Stable machine-readable snake_case error kind (`specs/tools/vcf-concat-v1.md` §6).
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::TooFewInputItems => "too_few_input_items",
            Self::UnterminatedStreamItem => "unterminated_stream_item",
            Self::TooManyItems { .. } => "too_many_items",
            Self::VcfIo { err, .. } => match err.kind() {
                VcfErrorKind::CompressedInput => "compressed_input",
                VcfErrorKind::EmptyInput => "empty_input",
                VcfErrorKind::MissingFileFormat
                | VcfErrorKind::MissingHeader
                | VcfErrorKind::InvalidHeader => "invalid_header",
                VcfErrorKind::LineTooLong { .. } => "line_too_long",
                VcfErrorKind::TooManyRecords { .. } => "too_many_records",
                VcfErrorKind::HeaderTooLarge { .. } => "header_too_large",
                VcfErrorKind::AfterError => "after_error",
                VcfErrorKind::Io => "io_error",
                _ => "invalid_record",
            },
            Self::SampleHeaderMismatch { .. } => "sample_header_mismatch",
            Self::HeaderDefinitionConflict { .. } => "header_definition_conflict",
            Self::OverlappingShards { .. } => "overlapping_shards",
            Self::TooManyRecords { .. } => "too_many_records",
            Self::Io(_) => "io_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Io(_) => 1,
            Self::InvalidConfig(_) | Self::TooFewInputItems | Self::UnterminatedStreamItem => 3,
            Self::TooManyItems { .. } | Self::TooManyRecords { .. } => 4,
            Self::VcfIo { err, .. } => match err.kind() {
                VcfErrorKind::Io => 1,
                VcfErrorKind::LineTooLong { .. }
                | VcfErrorKind::TooManyRecords { .. }
                | VcfErrorKind::HeaderTooLarge { .. } => 4,
                _ => 2,
            },
            Self::SampleHeaderMismatch { .. }
            | Self::HeaderDefinitionConflict { .. }
            | Self::OverlappingShards { .. } => 2,
        }
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Self::TooManyItems { .. } | Self::TooManyRecords { .. } => true,
            Self::VcfIo { err, .. } => err.is_limit(),
            _ => false,
        }
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Self::VcfIo { err, .. } => err.line(),
            _ => None,
        }
    }

    pub fn record(&self) -> Option<u64> {
        match self {
            Self::VcfIo { err, .. } => err.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::TooFewInputItems => {
                write!(
                    f,
                    "moonwater.vcf-concat requires at least 1 input VCF shard"
                )
            }
            Self::UnterminatedStreamItem => {
                write!(
                    f,
                    "active VCF shard was not terminated with end_item before finish"
                )
            }
            Self::TooManyItems { limit } => {
                write!(f, "input shard count exceeds max_items limit ({limit})")
            }
            Self::VcfIo { shard, err } => write!(f, "shard #{shard}: {err}"),
            Self::SampleHeaderMismatch { shard, detail } => {
                write!(f, "shard #{shard} sample header mismatch: {detail}")
            }
            Self::HeaderDefinitionConflict { shard, detail } => {
                write!(f, "shard #{shard} conflicts with shard #1: {detail}")
            }
            Self::OverlappingShards { shard, detail } => {
                write!(f, "shard #{shard} violates non-overlapping order: {detail}")
            }
            Self::TooManyRecords { limit } => {
                write!(
                    f,
                    "cumulative VCF variant count exceeds max_records limit ({limit})"
                )
            }
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::VcfIo { err, .. } => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Parse `schema.moonwater.vcf-concat.v1` JSON configuration.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| Error::InvalidConfig(format!("config is not valid UTF-8: {e}")))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Config::default());
    }
    let mut parser = JsonParser::new(trimmed);
    let obj = parser.parse_object()?;
    parser.expect_eof()?;

    let mut config = Config::default();
    for (k, v) in obj {
        match k.as_str() {
            "headerPolicy" => {
                let s = v.as_str().ok_or_else(|| {
                    Error::InvalidConfig("`headerPolicy` must be a string".into())
                })?;
                config.header_policy = match s {
                    "strict" => HeaderPolicy::Strict,
                    "first" => HeaderPolicy::First,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "`headerPolicy` must be \"strict\" or \"first\", got \"{other}\""
                        )))
                    }
                };
            }
            "allowOverlaps" => {
                config.allow_overlaps = v.as_bool().ok_or_else(|| {
                    Error::InvalidConfig("`allowOverlaps` must be a boolean".into())
                })?;
            }
            "allowDuplicatePositions" => {
                config.allow_duplicate_positions = v.as_bool().ok_or_else(|| {
                    Error::InvalidConfig("`allowDuplicatePositions` must be a boolean".into())
                })?;
            }
            unknown => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config key `{unknown}`"
                )));
            }
        }
    }
    Ok(config)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TagDef {
    number: String,
    ty: String,
}

#[derive(Debug, Clone)]
struct ReferenceHeader {
    column_count: usize,
    samples: Vec<String>,
    info_defs: HashMap<String, TagDef>,
    format_defs: HashMap<String, TagDef>,
}

impl ReferenceHeader {
    fn from_header(header: &VcfHeader, capture_defs: bool) -> Self {
        let mut info_defs = HashMap::new();
        let mut format_defs = HashMap::new();
        if capture_defs {
            extract_header_defs(&header.header_lines, &mut info_defs, &mut format_defs);
        }
        Self {
            column_count: header.column_count,
            samples: header.samples.clone(),
            info_defs,
            format_defs,
        }
    }

    fn validate_shard(
        &self,
        shard_num: usize,
        header: &VcfHeader,
        policy: HeaderPolicy,
    ) -> Result<(), Error> {
        if header.column_count != self.column_count || header.samples != self.samples {
            let detail = if header.column_count != self.column_count
                || header.samples.len() != self.samples.len()
            {
                format!(
                    "expected {} column(s) ({} sample(s)), found {} column(s) ({} sample(s))",
                    self.column_count,
                    self.samples.len(),
                    header.column_count,
                    header.samples.len()
                )
            } else {
                let idx = self
                    .samples
                    .iter()
                    .zip(header.samples.iter())
                    .position(|(a, b)| a != b)
                    .unwrap_or(0);
                format!(
                    "sample name mismatch at 0-based sample index {idx} ({} sample(s))",
                    header.samples.len()
                )
            };
            return Err(Error::SampleHeaderMismatch {
                shard: shard_num,
                detail,
            });
        }
        if policy == HeaderPolicy::Strict {
            let mut shard_info = HashMap::new();
            let mut shard_format = HashMap::new();
            extract_header_defs(&header.header_lines, &mut shard_info, &mut shard_format);
            for (id, found) in &shard_info {
                if let Some(expected) = self.info_defs.get(id) {
                    if expected != found {
                        return Err(Error::HeaderDefinitionConflict {
                            shard: shard_num,
                            detail: "conflicting ##INFO header definition (Number/Type) relative to shard #1".to_string(),
                        });
                    }
                }
            }
            for (id, found) in &shard_format {
                if let Some(expected) = self.format_defs.get(id) {
                    if expected != found {
                        return Err(Error::HeaderDefinitionConflict {
                            shard: shard_num,
                            detail: "conflicting ##FORMAT header definition (Number/Type) relative to shard #1".to_string(),
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

fn extract_header_defs(
    lines: &[Vec<u8>],
    info_defs: &mut HashMap<String, TagDef>,
    format_defs: &mut HashMap<String, TagDef>,
) {
    for raw in lines {
        let Ok(line) = std::str::from_utf8(raw) else {
            continue;
        };
        if let Some(inner) = line
            .strip_prefix("##INFO=<")
            .and_then(|s| s.strip_suffix('>'))
        {
            if let Some((id, def)) = parse_structured_meta(inner) {
                info_defs.entry(id).or_insert(def);
            }
        } else if let Some(inner) = line
            .strip_prefix("##FORMAT=<")
            .and_then(|s| s.strip_suffix('>'))
        {
            if let Some((id, def)) = parse_structured_meta(inner) {
                format_defs.entry(id).or_insert(def);
            }
        }
    }
}

/// Parse `ID=...,Number=...,Type=...,Description="..."` respecting quoted commas.
fn parse_structured_meta(inner: &str) -> Option<(String, TagDef)> {
    let mut id: Option<String> = None;
    let mut number: Option<String> = None;
    let mut ty: Option<String> = None;

    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
            }
            continue;
        }
        let key = &inner[key_start..i];
        i += 1; // skip '='

        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let v_start = i;
            let mut escaped = false;
            while i < bytes.len() {
                if escaped {
                    escaped = false;
                } else if bytes[i] == b'\\' {
                    escaped = true;
                } else if bytes[i] == b'"' {
                    break;
                }
                i += 1;
            }
            let slice = &inner[v_start..i];
            if i < bytes.len() && bytes[i] == b'"' {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
            }
            slice
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            let slice = &inner[v_start..i];
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
            }
            slice
        };

        match key {
            "ID" => id = Some(val.to_string()),
            "Number" => number = Some(val.to_string()),
            "Type" => ty = Some(val.to_string()),
            _ => {}
        }
    }

    Some((
        id?,
        TagDef {
            number: number.unwrap_or_default(),
            ty: ty.unwrap_or_default(),
        },
    ))
}

#[derive(Default)]
struct OrderTracker {
    finished_chroms: HashSet<String>,
    current_chrom: Option<String>,
    last_pos: u64,
}

impl OrderTracker {
    fn check(
        &mut self,
        shard_num: usize,
        chrom: &str,
        pos: u64,
        allow_duplicate_positions: bool,
    ) -> Result<(), Error> {
        match &self.current_chrom {
            None => {
                self.current_chrom = Some(chrom.to_string());
                self.last_pos = pos;
                Ok(())
            }
            Some(cur) if cur == chrom => {
                if pos < self.last_pos {
                    return Err(Error::OverlappingShards {
                        shard: shard_num,
                        detail: format!(
                            "contig moved backward from POS {} to POS {pos}",
                            self.last_pos
                        ),
                    });
                }
                if !allow_duplicate_positions && pos == self.last_pos {
                    return Err(Error::OverlappingShards {
                        shard: shard_num,
                        detail: format!(
                            "duplicate position at POS {pos} disallowed by allowDuplicatePositions=false"
                        ),
                    });
                }
                self.last_pos = pos;
                Ok(())
            }
            Some(_) => {
                if self.finished_chroms.contains(chrom) {
                    return Err(Error::OverlappingShards {
                        shard: shard_num,
                        detail: "a contig reappeared after another contig had already started"
                            .to_string(),
                    });
                }
                if let Some(prev) = self.current_chrom.replace(chrom.to_string()) {
                    self.finished_chroms.insert(prev);
                }
                self.last_pos = pos;
                Ok(())
            }
        }
    }
}

/// Variadic streaming VCF 4.x shard concatenator (`moonwater-stream-v2`).
pub struct VcfConcatStream {
    config: Config,
    limits: Limits,
    max_items: usize,
    items_completed: usize,
    active_decoder: Option<PushVcfDecoder>,
    active_header_checked: bool,
    active_has_bytes: bool,
    ref_header: Option<ReferenceHeader>,
    order: OrderTracker,
    total_records: usize,
    failed: bool,
    finished: bool,
}

impl VcfConcatStream {
    /// Create a streaming concatenator with [`DEFAULT_MAX_ITEMS`].
    pub fn new(config: Config, limits: Limits) -> Self {
        Self::with_max_items(config, limits, DEFAULT_MAX_ITEMS)
    }

    /// Create a streaming concatenator with an explicit shard cap (`max_items`).
    pub fn with_max_items(config: Config, limits: Limits, max_items: usize) -> Self {
        Self {
            config,
            limits,
            max_items,
            items_completed: 0,
            active_decoder: None,
            active_header_checked: false,
            active_has_bytes: false,
            ref_header: None,
            order: OrderTracker::default(),
            total_records: 0,
            failed: false,
            finished: false,
        }
    }

    /// Push a chunk of bytes belonging to the current VCF shard.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if self.failed || self.finished {
            return Err(Error::InvalidConfig(
                "vcf-concat stream is already finished or failed".into(),
            ));
        }
        let res = self.push_inner(chunk, out);
        if res.is_err() {
            self.failed = true;
        }
        res
    }

    fn ensure_active_shard(&mut self) -> Result<(), Error> {
        if self.active_decoder.is_none() {
            if self.items_completed >= self.max_items {
                return Err(Error::TooManyItems {
                    limit: self.max_items,
                });
            }
            let remaining = self.limits.max_records.saturating_sub(self.total_records);
            let shard_limits = Limits {
                max_records: remaining,
                ..self.limits
            };
            self.active_decoder = Some(PushVcfDecoder::with_limits(shard_limits));
            self.active_header_checked = false;
            self.active_has_bytes = false;
        }
        Ok(())
    }

    fn handle_header(
        shard_num: usize,
        header: &VcfHeader,
        ref_header: &mut Option<ReferenceHeader>,
        header_checked: &mut bool,
        policy: HeaderPolicy,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        if *header_checked {
            return Ok(());
        }
        match ref_header {
            None => {
                for line in &header.header_lines {
                    out.extend_from_slice(line);
                    out.push(b'\n');
                }
                *ref_header = Some(ReferenceHeader::from_header(
                    header,
                    policy == HeaderPolicy::Strict,
                ));
            }
            Some(first) => {
                first.validate_shard(shard_num, header, policy)?;
            }
        }
        *header_checked = true;
        Ok(())
    }

    fn push_inner(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        self.ensure_active_shard()?;
        if chunk.is_empty() {
            return Ok(());
        }
        self.active_has_bytes = true;
        let shard_num = self.items_completed + 1;
        let policy = self.config.header_policy;
        let allow_overlaps = self.config.allow_overlaps;
        let allow_dup = self.config.allow_duplicate_positions;
        let max_records = self.limits.max_records;

        let decoder = self.active_decoder.as_mut().expect("active decoder set");
        let ref_header = &mut self.ref_header;
        let header_checked = &mut self.active_header_checked;
        let order = &mut self.order;
        let total_records = &mut self.total_records;

        decoder
            .push(chunk, &mut |header,
                               record,
                               raw_line,
                               _line_no,
                               _rec_idx| {
                Self::handle_header(shard_num, header, ref_header, header_checked, policy, out)?;
                if *total_records >= max_records {
                    return Err(Error::TooManyRecords { limit: max_records });
                }
                *total_records += 1;
                if !allow_overlaps {
                    order.check(shard_num, &record.chrom, record.pos, allow_dup)?;
                }
                out.extend_from_slice(raw_line);
                out.push(b'\n');
                Ok(())
            })
            .map_err(|e| match e {
                PushVcfError::Decode(err) => Error::VcfIo {
                    shard: shard_num,
                    err,
                },
                PushVcfError::Callback(err) => err,
            })?;

        // If header finished without any data record yet (e.g., shard #1 header arrived
        // before records), eagerly emit/validate it so downstream consumers get the header early.
        if !*header_checked {
            if let Some(header) = decoder.header() {
                Self::handle_header(shard_num, header, ref_header, header_checked, policy, out)?;
            }
        }
        Ok(())
    }

    /// Terminate the current VCF shard (`mw_stream_end_item`).
    pub fn end_item(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.failed || self.finished {
            return Err(Error::InvalidConfig(
                "vcf-concat stream is already finished or failed".into(),
            ));
        }
        let res = self.end_item_inner(out);
        if res.is_err() {
            self.failed = true;
        }
        res
    }

    fn end_item_inner(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        self.ensure_active_shard()?;
        let shard_num = self.items_completed + 1;
        let policy = self.config.header_policy;
        let allow_overlaps = self.config.allow_overlaps;
        let allow_dup = self.config.allow_duplicate_positions;
        let max_records = self.limits.max_records;

        let mut decoder = self.active_decoder.take().expect("active decoder set");
        let ref_header = &mut self.ref_header;
        let header_checked = &mut self.active_header_checked;
        let order = &mut self.order;
        let total_records = &mut self.total_records;

        let header = decoder
            .finish(&mut |header, record, raw_line, _line_no, _rec_idx| {
                Self::handle_header(shard_num, header, ref_header, header_checked, policy, out)?;
                if *total_records >= max_records {
                    return Err(Error::TooManyRecords { limit: max_records });
                }
                *total_records += 1;
                if !allow_overlaps {
                    order.check(shard_num, &record.chrom, record.pos, allow_dup)?;
                }
                out.extend_from_slice(raw_line);
                out.push(b'\n');
                Ok(())
            })
            .map_err(|e| match e {
                PushVcfError::Decode(err) => Error::VcfIo {
                    shard: shard_num,
                    err,
                },
                PushVcfError::Callback(err) => err,
            })?;

        // Handle header-only shards (0 data records).
        Self::handle_header(shard_num, &header, ref_header, header_checked, policy, out)?;

        self.items_completed += 1;
        self.active_header_checked = false;
        self.active_has_bytes = false;
        Ok(())
    }

    /// Finalize concatenation after all shards have completed.
    pub fn finish(mut self, _out: &mut Vec<u8>) -> Result<(), Error> {
        if self.failed || self.finished {
            return Err(Error::InvalidConfig(
                "vcf-concat stream is already finished or failed".into(),
            ));
        }
        self.finished = true;
        if self.active_decoder.is_some() && self.active_has_bytes {
            return Err(Error::UnterminatedStreamItem);
        }
        if self.items_completed == 0 {
            return Err(Error::TooFewInputItems);
        }
        Ok(())
    }
}

/// Convenience helper: concatenate in-memory VCF slices into one `Vec<u8>`.
pub fn concat_slices(shards: &[&[u8]], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut stream = VcfConcatStream::new(config.clone(), limits);
    let mut out = Vec::new();
    for shard in shards {
        stream.push(shard, &mut out)?;
        stream.end_item(&mut out)?;
    }
    stream.finish(&mut out)?;
    Ok(out)
}

/// Stream an ordered iterator of VCF shard readers into `writer` with bounded memory.
pub fn concat_readers<I, R, W>(
    readers: I,
    mut writer: W,
    config: &Config,
    limits: Limits,
) -> Result<(), Error>
where
    I: IntoIterator<Item = R>,
    R: io::Read,
    W: io::Write,
{
    let mut stream = VcfConcatStream::new(config.clone(), limits);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut out = Vec::with_capacity(64 * 1024);
    for mut reader in readers {
        loop {
            let n = reader.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            stream.push(&chunk[..n], &mut out)?;
            if !out.is_empty() {
                writer.write_all(&out)?;
                out.clear();
            }
        }
        stream.end_item(&mut out)?;
        if !out.is_empty() {
            writer.write_all(&out)?;
            out.clear();
        }
    }
    stream.finish(&mut out)?;
    if !out.is_empty() {
        writer.write_all(&out)?;
    }
    writer.flush()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal strict zero-dependency JSON parser for Config
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum JsonValue {
    Bool(bool),
    Str(String),
    Other,
}

impl JsonValue {
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

const MAX_JSON_DEPTH: usize = 64;

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            src: s.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len()
            && matches!(self.src[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn expect_eof(&mut self) -> Result<(), Error> {
        self.skip_ws();
        if self.pos != self.src.len() {
            return Err(Error::InvalidConfig(format!(
                "trailing characters at byte offset {}",
                self.pos
            )));
        }
        Ok(())
    }

    fn enter_container(&mut self) -> Result<(), Error> {
        self.depth = self
            .depth
            .checked_add(1)
            .ok_or_else(|| Error::InvalidConfig("JSON nesting depth exceeded".into()))?;
        if self.depth > MAX_JSON_DEPTH {
            return Err(Error::InvalidConfig(format!(
                "JSON nesting depth exceeds maximum ({MAX_JSON_DEPTH})"
            )));
        }
        Ok(())
    }

    fn parse_object(&mut self) -> Result<Vec<(String, JsonValue)>, Error> {
        self.skip_ws();
        if self.peek() != Some(b'{') {
            return Err(Error::InvalidConfig("config must be a JSON object".into()));
        }
        self.enter_container()?;
        self.pos += 1;
        self.skip_ws();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(entries);
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(Error::InvalidConfig("expected ':' after object key".into()));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected ',' or '}' in JSON object".into(),
                    ))
                }
            }
        }
        Ok(entries)
    }

    fn parse_value(&mut self) -> Result<JsonValue, Error> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some(b't') if self.src[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') if self.src[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonValue::Bool(false))
            }
            Some(b'n') if self.src[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonValue::Other)
            }
            Some(b'-' | b'0'..=b'9') => {
                self.skip_number()?;
                Ok(JsonValue::Other)
            }
            Some(b'[') => {
                self.skip_array()?;
                Ok(JsonValue::Other)
            }
            Some(b'{') => {
                let _ = self.parse_object()?;
                Ok(JsonValue::Other)
            }
            _ => Err(Error::InvalidConfig(format!(
                "invalid JSON value at byte offset {}",
                self.pos
            ))),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        if self.pos + 4 > self.src.len() {
            return Err(Error::InvalidConfig("incomplete \\u escape".into()));
        }
        let hex = std::str::from_utf8(&self.src[self.pos..self.pos + 4])
            .map_err(|_| Error::InvalidConfig("bad \\u escape".into()))?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidConfig("bad \\u hex".into()));
        }
        let code =
            u16::from_str_radix(hex, 16).map_err(|_| Error::InvalidConfig("bad \\u hex".into()))?;
        self.pos += 4;
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        if self.peek() != Some(b'"') {
            return Err(Error::InvalidConfig("expected JSON string".into()));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.src.len() {
                        return Err(Error::InvalidConfig("unterminated escape".into()));
                    }
                    let esc = self.src[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&hi) {
                                if !self.src[self.pos..].starts_with(b"\\u") {
                                    return Err(Error::InvalidConfig(
                                        "unpaired UTF-16 high surrogate in JSON string".into(),
                                    ));
                                }
                                self.pos += 2;
                                let lo = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err(Error::InvalidConfig(
                                        "invalid UTF-16 low surrogate in JSON string".into(),
                                    ));
                                }
                                let code = 0x10000
                                    + (((u32::from(hi) - 0xD800) << 10) | (u32::from(lo) - 0xDC00));
                                char::from_u32(code).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode codepoint".into())
                                })?
                            } else if (0xDC00..=0xDFFF).contains(&hi) {
                                return Err(Error::InvalidConfig(
                                    "unexpected UTF-16 low surrogate in JSON string".into(),
                                ));
                            } else {
                                char::from_u32(u32::from(hi)).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode codepoint".into())
                                })?
                            };
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(format!(
                                "invalid escape sequence `\\{}`",
                                esc as char
                            )))
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".into(),
                    ))
                }
                _ => {
                    // Preserve valid UTF-8 sequences directly.
                    let start = self.pos - 1;
                    let ch_len = utf8_char_len(b)?;
                    if start + ch_len > self.src.len() {
                        return Err(Error::InvalidConfig(
                            "truncated UTF-8 in JSON string".into(),
                        ));
                    }
                    let s = std::str::from_utf8(&self.src[start..start + ch_len])
                        .map_err(|_| Error::InvalidConfig("invalid UTF-8 in JSON string".into()))?;
                    out.push_str(s);
                    self.pos = start + ch_len;
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".into()))
    }

    fn skip_number(&mut self) -> Result<(), Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') = self.peek() {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(Error::InvalidConfig("invalid JSON number".into()));
        }
        Ok(())
    }

    fn skip_array(&mut self) -> Result<(), Error> {
        self.enter_container()?;
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(());
        }
        loop {
            let _ = self.parse_value()?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                _ => return Err(Error::InvalidConfig("invalid JSON array".into())),
            }
        }
    }
}

fn utf8_char_len(first: u8) -> Result<usize, Error> {
    if first < 0x80 {
        Ok(1)
    } else if first & 0xE0 == 0xC0 {
        Ok(2)
    } else if first & 0xF0 == 0xE0 {
        Ok(3)
    } else if first & 0xF8 == 0xF0 {
        Ok(4)
    } else {
        Err(Error::InvalidConfig("invalid UTF-8 lead byte".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHARD1: &[u8] = include_bytes!("../fixtures/shard1.vcf");
    const SHARD2: &[u8] = include_bytes!("../fixtures/shard2.vcf");
    const EXPECTED: &[u8] = include_bytes!("../fixtures/expected-concat.vcf");

    #[test]
    fn concatenates_golden_fixtures_with_chunk_invariance() {
        let cfg = Config::default();
        let direct = concat_slices(&[SHARD1, SHARD2], &cfg, Limits::default()).unwrap();
        assert_eq!(direct, EXPECTED);

        for chunk_sz in [1usize, 7, 31, 128, 4096] {
            let mut stream = VcfConcatStream::new(cfg.clone(), Limits::default());
            let mut out = Vec::new();
            for shard in [SHARD1, SHARD2] {
                for chunk in shard.chunks(chunk_sz) {
                    stream.push(chunk, &mut out).unwrap();
                }
                stream.end_item(&mut out).unwrap();
            }
            stream.finish(&mut out).unwrap();
            assert_eq!(out, EXPECTED, "chunk_sz={chunk_sz}");
        }
    }

    #[test]
    fn detects_sample_mismatch_header_conflict_and_overlaps() {
        let bad_samples = concat!(
            "##fileformat=VCFv4.2\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS2\tS1\n",
            "chr2\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/0\t0/1\n",
        )
        .as_bytes();
        let err = concat_slices(
            &[SHARD1, bad_samples],
            &Config::default(),
            Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "sample_header_mismatch");
        assert_eq!(err.exit_code(), 2);

        let bad_info_def = concat!(
            "##fileformat=VCFv4.2\n",
            "##INFO=<ID=DP,Number=1,Type=Float,Description=\"Depth as float\">\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n",
            "chr2\t10\t.\tA\tG\t50\tPASS\tDP=4.2\tGT\t0/0\t0/1\n",
        )
        .as_bytes();
        let err = concat_slices(
            &[SHARD1, bad_info_def],
            &Config::default(),
            Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "header_definition_conflict");
        assert_eq!(err.exit_code(), 2);

        // headerPolicy="first" permits the differing INFO Type
        let first_cfg = parse_config(br#"{"headerPolicy":"first"}"#).unwrap();
        let ok = concat_slices(&[SHARD1, bad_info_def], &first_cfg, Limits::default()).unwrap();
        assert!(ok.ends_with(b"chr2\t10\t.\tA\tG\t50\tPASS\tDP=4.2\tGT\t0/0\t0/1\n"));

        // Duplicate position rejected when allowDuplicatePositions=false
        let no_dup = parse_config(br#"{"allowDuplicatePositions":false}"#).unwrap();
        let err = concat_slices(&[SHARD1, SHARD2], &no_dup, Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "overlapping_shards");

        // Backward POS rejected when allowOverlaps=false, allowed when allowOverlaps=true
        let err =
            concat_slices(&[SHARD2, SHARD1], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "overlapping_shards");

        let allow_ov = parse_config(br#"{"allowOverlaps":true}"#).unwrap();
        let ok = concat_slices(&[SHARD2, SHARD1], &allow_ov, Limits::default()).unwrap();
        assert!(ok.contains(&b'\n'));
    }

    #[test]
    fn handles_header_only_shards_and_rejects_empty_session() {
        let header_only = concat!(
            "##fileformat=VCFv4.2\n",
            "##FILTER=<ID=PASS,Description=\"All filters passed\">\n",
            "##contig=<ID=chr1,length=100000>\n",
            "##contig=<ID=chr2,length=100000>\n",
            "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Total Depth\">\n",
            "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n",
        )
        .as_bytes();
        let out = concat_slices(
            &[header_only, SHARD2],
            &Config::default(),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(out, SHARD2);

        let err = concat_slices(&[], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "too_few_input_items");
        assert_eq!(err.exit_code(), 3);
    }
}
