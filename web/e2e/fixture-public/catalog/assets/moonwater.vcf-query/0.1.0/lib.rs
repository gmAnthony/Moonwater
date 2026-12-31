//! Moonwater Microtool: `moonwater.vcf-query`
//! Version: `0.1.0`
//! Contract: `specs/tools/vcf-query-v1.md` (ADR-0033)
//! License: `MIT OR Apache-2.0`
//! Classification: Zero-dependency scientific core (`moonwater-vcfio` only,
//! `#![forbid(unsafe_code)]`, 0 external crates, 0 WASM host imports).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Single-pass streaming plain-text VCF 4.x → TSV extractor with explicit
//! structured column selectors (`CHROM`, `POS`, `ID`, `REF`, `ALT`, `QUAL`,
//! `FILTER`, `SAMPLE`, `INFO/<KEY>`, `FORMAT/<KEY>`).
//!
//! ```
//! use moonwater_vcf_query::{parse_config, query_vcf_bytes, Limits};
//!
//! let vcf = concat!(
//!     "##fileformat=VCFv4.2\n",
//!     "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n",
//!     "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
//!     "chr1\t100\trs1\tA\tG\t50\tPASS\tDP=42\n",
//! ).as_bytes();
//! let cfg = parse_config(br#"{"columns":["CHROM","POS","INFO/DP"]}"#).unwrap();
//! let tsv = query_vcf_bytes(vcf, &cfg, &Limits::default()).unwrap();
//! assert_eq!(tsv, b"CHROM\tPOS\tINFO/DP\nchr1\t100\t42\n");
//! ```

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read, Write};

pub use moonwater_vcfio::Limits;
use moonwater_vcfio::{ErrorKind as VcfErrorKind, PushVcfDecoder, PushVcfError, VcfHeader};

/// Sample expansion mode when `FORMAT/<KEY>` or `SAMPLE` selectors are present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SampleMode {
    /// Emit one row per `(variant, selected_sample)`; `"SAMPLE"` appears only
    /// where explicitly listed in `columns` (ADR-0033 §4 Decision 5).
    #[default]
    Long,
    /// Emit one row per variant, expanding each `"FORMAT/<KEY>"` across
    /// selected samples as `<SAMPLE>:<KEY>` in exact selected sample order.
    Wide,
}

/// A single validated output column selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnSpec {
    Chrom,
    Pos,
    Id,
    Ref,
    Alt,
    Qual,
    Filter,
    Sample,
    Info(String),
    Format(String),
}

impl ColumnSpec {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "CHROM" => Ok(Self::Chrom),
            "POS" => Ok(Self::Pos),
            "ID" => Ok(Self::Id),
            "REF" => Ok(Self::Ref),
            "ALT" => Ok(Self::Alt),
            "QUAL" => Ok(Self::Qual),
            "FILTER" => Ok(Self::Filter),
            "SAMPLE" => Ok(Self::Sample),
            other => {
                if let Some(key) = other.strip_prefix("INFO/") {
                    validate_tag_key("INFO", key)?;
                    Ok(Self::Info(key.to_string()))
                } else if let Some(key) = other.strip_prefix("FORMAT/") {
                    validate_tag_key("FORMAT", key)?;
                    Ok(Self::Format(key.to_string()))
                } else {
                    Err(format!("unknown column selector `{other}`"))
                }
            }
        }
    }

    fn header_label(&self) -> String {
        match self {
            Self::Chrom => "CHROM".to_string(),
            Self::Pos => "POS".to_string(),
            Self::Id => "ID".to_string(),
            Self::Ref => "REF".to_string(),
            Self::Alt => "ALT".to_string(),
            Self::Qual => "QUAL".to_string(),
            Self::Filter => "FILTER".to_string(),
            Self::Sample => "SAMPLE".to_string(),
            Self::Info(k) => format!("INFO/{k}"),
            Self::Format(k) => format!("FORMAT/{k}"),
        }
    }
}

fn validate_tag_key(prefix: &str, key: &str) -> Result<(), String> {
    if key.is_empty()
        || key
            .bytes()
            .any(|b| b <= 0x20 || b >= 0x7F || b == b'=' || b == b';' || b == b':')
    {
        return Err(format!("invalid {prefix} tag key"));
    }
    Ok(())
}

/// Explicit scientific configuration for `moonwater.vcf-query` (`schema.moonwater.vcf-query.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub columns: Vec<ColumnSpec>,
    pub sample_mode: SampleMode,
    pub samples: Option<Vec<String>>,
    pub include_header: bool,
    pub missing_value: String,
    pub allow_undeclared_tags: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            columns: vec![
                ColumnSpec::Chrom,
                ColumnSpec::Pos,
                ColumnSpec::Ref,
                ColumnSpec::Alt,
                ColumnSpec::Qual,
                ColumnSpec::Filter,
            ],
            sample_mode: SampleMode::Long,
            samples: None,
            include_header: true,
            missing_value: ".".to_string(),
            allow_undeclared_tags: true,
        }
    }
}

impl Config {
    /// Validate cross-field configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.columns.is_empty() {
            return Err(Error::InvalidConfig(
                "`columns` must contain at least one selector".to_string(),
            ));
        }
        if self
            .missing_value
            .bytes()
            .any(|b| b == b'\t' || b == b'\r' || b == b'\n')
        {
            return Err(Error::InvalidConfig(
                "`missingValue` must not contain tabs or newlines".to_string(),
            ));
        }
        if self.sample_mode == SampleMode::Wide
            && self.columns.iter().any(|c| matches!(c, ColumnSpec::Sample))
        {
            return Err(Error::InvalidConfig(
                "`SAMPLE` column selector is only valid when `sampleMode` is `\"long\"`"
                    .to_string(),
            ));
        }
        if let Some(samples) = &self.samples {
            if samples.is_empty() {
                return Err(Error::InvalidConfig(
                    "`samples` must be null or a non-empty array of sample names".to_string(),
                ));
            }
            let mut seen = HashSet::with_capacity(samples.len());
            for s in samples {
                if s.is_empty() || s.bytes().any(|b| b == b'\t' || b == b'\r' || b == b'\n') {
                    return Err(Error::InvalidConfig(
                        "`samples` entries must be non-empty without tabs or newlines".to_string(),
                    ));
                }
                if !seen.insert(s.as_str()) {
                    return Err(Error::InvalidConfig(
                        "`samples` must not contain duplicate sample names".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn uses_sample_expansion(&self) -> bool {
        self.columns
            .iter()
            .any(|c| matches!(c, ColumnSpec::Sample | ColumnSpec::Format(_)))
    }
}

/// Structured PHI-safe error returned by `moonwater.vcf-query`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    VcfIo(moonwater_vcfio::Error),
    NoSamplesForFormatColumn,
    UnknownSample { index: usize },
    UndeclaredTag { section: &'static str, tag: String },
    InvalidUtf8 { line: u64, record: u64 },
    Io(io::Error),
}

impl Error {
    /// Stable machine-readable snake_case error kind (`specs/tools/vcf-query-v1.md` §6).
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::VcfIo(e) => match e.kind() {
                VcfErrorKind::CompressedInput => "compressed_input",
                VcfErrorKind::EmptyInput => "empty_input",
                VcfErrorKind::MissingFileFormat
                | VcfErrorKind::MissingHeader
                | VcfErrorKind::InvalidHeader => "invalid_header",
                VcfErrorKind::EmptyLine
                | VcfErrorKind::TooFewFields { .. }
                | VcfErrorKind::ColumnCountMismatch { .. }
                | VcfErrorKind::InvalidChrom
                | VcfErrorKind::InvalidPos
                | VcfErrorKind::InvalidId
                | VcfErrorKind::InvalidRef
                | VcfErrorKind::InvalidAlt
                | VcfErrorKind::InvalidQual
                | VcfErrorKind::InvalidFilter
                | VcfErrorKind::InvalidField => "invalid_record",
                VcfErrorKind::LineTooLong { .. } => "line_too_long",
                VcfErrorKind::TooManyRecords { .. } => "too_many_records",
                VcfErrorKind::HeaderTooLarge { .. } => "header_too_large",
                VcfErrorKind::AfterError => "after_error",
                VcfErrorKind::Io => "io_error",
                _ => "invalid_record",
            },
            Self::NoSamplesForFormatColumn => "no_samples_for_format_column",
            Self::UnknownSample { .. } => "unknown_sample",
            Self::UndeclaredTag { .. } => "undeclared_tag",
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::Io(_) => "io_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Io(_) => 1,
            Self::InvalidConfig(_) => 3,
            Self::VcfIo(e) => match e.kind() {
                VcfErrorKind::Io => 1,
                VcfErrorKind::LineTooLong { .. }
                | VcfErrorKind::TooManyRecords { .. }
                | VcfErrorKind::HeaderTooLarge { .. } => 4,
                _ => 2,
            },
            Self::NoSamplesForFormatColumn
            | Self::UnknownSample { .. }
            | Self::UndeclaredTag { .. }
            | Self::InvalidUtf8 { .. } => 2,
        }
    }

    pub fn is_config(&self) -> bool {
        matches!(self, Self::InvalidConfig(_))
    }

    pub fn is_limit(&self) -> bool {
        matches!(self, Self::VcfIo(e) if e.is_limit())
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Self::InvalidUtf8 { line, .. } => Some(*line),
            Self::VcfIo(e) => e.line(),
            _ => None,
        }
    }

    pub fn record(&self) -> Option<u64> {
        match self {
            Self::InvalidUtf8 { record, .. } => Some(*record),
            Self::VcfIo(e) => e.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::VcfIo(e) => write!(f, "{e}"),
            Self::NoSamplesForFormatColumn => write!(
                f,
                "VCF header declares 0 sample columns, but `columns` selects FORMAT or SAMPLE fields"
            ),
            Self::UnknownSample { index } => write!(
                f,
                "requested sample at config index {index} was not found in VCF #CHROM header"
            ),
            Self::UndeclaredTag { section, tag } => write!(
                f,
                "requested {section} tag `{tag}` is not declared in VCF header (`allowUndeclaredTags=false`)"
            ),
            Self::InvalidUtf8 { line, record } => write!(
                f,
                "invalid UTF-8 bytes in VCF data record (line {line}) (record {record})"
            ),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON configuration parser (schema.moonwater.vcf-query.v1)
// ---------------------------------------------------------------------------

/// Strictly parse `schema.moonwater.vcf-query.v1` JSON configuration bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut cfg = Config::default();
    let mut seen = HashSet::new();

    if p.peek() == Some(b'}') {
        p.pos += 1;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(Error::InvalidConfig(
                "trailing tokens after JSON object".to_string(),
            ));
        }
        cfg.validate()?;
        return Ok(cfg);
    }

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        if !seen.insert(key.clone()) {
            return Err(Error::InvalidConfig(format!(
                "duplicate config key `{key}`"
            )));
        }
        p.skip_ws();
        p.expect_byte(b':')?;
        p.skip_ws();

        match key.as_str() {
            "columns" => {
                let raw_cols = p.parse_string_array()?;
                let mut cols = Vec::with_capacity(raw_cols.len());
                for raw in raw_cols {
                    cols.push(ColumnSpec::parse(&raw).map_err(Error::InvalidConfig)?);
                }
                cfg.columns = cols;
            }
            "sampleMode" => {
                let s = p.parse_string()?;
                cfg.sample_mode = match s.as_str() {
                    "long" => SampleMode::Long,
                    "wide" => SampleMode::Wide,
                    _ => {
                        return Err(Error::InvalidConfig(format!(
                            "invalid `sampleMode` `{s}` (expected `\"long\"` or `\"wide\"`)"
                        )));
                    }
                };
            }
            "samples" => {
                if p.try_null() {
                    cfg.samples = None;
                } else {
                    cfg.samples = Some(p.parse_string_array()?);
                }
            }
            "includeHeader" => {
                cfg.include_header = p.parse_bool()?;
            }
            "missingValue" => {
                cfg.missing_value = p.parse_string()?;
            }
            "allowUndeclaredTags" => {
                cfg.allow_undeclared_tags = p.parse_bool()?;
            }
            unknown => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config key `{unknown}`"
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
                    "expected `,` or `}` in config JSON".to_string(),
                ));
            }
        }
    }

    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "trailing tokens after JSON object".to_string(),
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
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` in config JSON",
                expected as char
            ))),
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

    fn parse_bool(&mut self) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig("expected boolean value".to_string()))
        }
    }

    fn parse_string_array(&mut self) -> Result<Vec<String>, Error> {
        self.expect_byte(b'[')?;
        self.skip_ws();
        let mut out = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(out);
        }
        loop {
            self.skip_ws();
            out.push(self.parse_string()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `]` in string array".to_string(),
                    ));
                }
            }
        }
        Ok(out)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| {
                        Error::InvalidConfig("unterminated string escape".to_string())
                    })?;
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
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // High surrogate: require \uXXXX low surrogate
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err(Error::InvalidConfig(
                                        "unpaired UTF-16 surrogate in JSON string".to_string(),
                                    ));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(Error::InvalidConfig(
                                        "invalid UTF-16 surrogate pair in JSON string".to_string(),
                                    ));
                                }
                                let cp = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                let ch = char::from_u32(cp).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode scalar".to_string())
                                })?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(u32::from(code)).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode escape".to_string())
                                })?;
                                out.push(ch);
                            }
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported JSON escape sequence".to_string(),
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
                    // Advance full UTF-8 char starting at `self.pos - 1`
                    let start = self.pos - 1;
                    let s = std::str::from_utf8(&self.bytes[start..]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                    })?;
                    let ch = s.chars().next().unwrap();
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config JSON".to_string(),
        ))
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        if self.pos + 4 > self.bytes.len() {
            return Err(Error::InvalidConfig("truncated \\u escape".to_string()));
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| Error::InvalidConfig("invalid \\u escape".to_string()))?;
        let val = u16::from_str_radix(hex, 16)
            .map_err(|_| Error::InvalidConfig("invalid hex in \\u escape".to_string()))?;
        self.pos += 4;
        Ok(val)
    }
}

// ---------------------------------------------------------------------------
// VCF header metadata extraction (INFO/FORMAT declarations & Type=Flag)
// ---------------------------------------------------------------------------

struct HeaderMeta {
    selected_samples: Vec<(usize, String)>,
    declared_info: HashSet<String>,
    flag_info: HashSet<String>,
    declared_format: HashSet<String>,
}

fn parse_structured_header_field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let mut in_quotes = false;
    let mut escaped = false;
    let bytes = body.as_bytes();
    let mut seg_start = 0usize;
    let mut i = 0usize;
    while i <= bytes.len() {
        let at_end = i == bytes.len();
        let b = if at_end { b',' } else { bytes[i] };
        if !at_end && escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if !at_end && b == b'\\' && in_quotes {
            escaped = true;
            i += 1;
            continue;
        }
        if !at_end && b == b'"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if !in_quotes && (at_end || b == b',') {
            let seg = &body[seg_start..i];
            if let Some((k, v)) = seg.split_once('=') {
                if k.trim() == key {
                    return Some(v.trim());
                }
            }
            seg_start = i + 1;
        }
        i += 1;
    }
    None
}

fn build_header_meta(header: &VcfHeader, config: &Config) -> Result<HeaderMeta, Error> {
    let mut declared_info = HashSet::new();
    let mut flag_info = HashSet::new();
    let mut declared_format = HashSet::new();

    for raw in &header.header_lines {
        if let Ok(line) = std::str::from_utf8(raw) {
            if let Some(rest) = line
                .strip_prefix("##INFO=<")
                .and_then(|s| s.strip_suffix('>'))
            {
                if let Some(id) = parse_structured_header_field(rest, "ID") {
                    declared_info.insert(id.to_string());
                    if parse_structured_header_field(rest, "Type") == Some("Flag") {
                        flag_info.insert(id.to_string());
                    }
                }
            } else if let Some(rest) = line
                .strip_prefix("##FORMAT=<")
                .and_then(|s| s.strip_suffix('>'))
            {
                if let Some(id) = parse_structured_header_field(rest, "ID") {
                    declared_format.insert(id.to_string());
                }
            }
        }
    }

    if !config.allow_undeclared_tags {
        for col in &config.columns {
            match col {
                ColumnSpec::Info(k) if !declared_info.contains(k) => {
                    return Err(Error::UndeclaredTag {
                        section: "INFO",
                        tag: k.clone(),
                    });
                }
                ColumnSpec::Format(k) if !declared_format.contains(k) => {
                    return Err(Error::UndeclaredTag {
                        section: "FORMAT",
                        tag: k.clone(),
                    });
                }
                _ => {}
            }
        }
    }

    // Build sample lookup map
    let mut sample_index: HashMap<&str, usize> = HashMap::with_capacity(header.samples.len());
    for (idx, name) in header.samples.iter().enumerate() {
        sample_index.entry(name.as_str()).or_insert(idx);
    }

    let selected_samples = match &config.samples {
        Some(requested) => {
            let mut out = Vec::with_capacity(requested.len());
            for (cfg_idx, name) in requested.iter().enumerate() {
                match sample_index.get(name.as_str()) {
                    Some(&hdr_idx) => out.push((hdr_idx, name.clone())),
                    None => return Err(Error::UnknownSample { index: cfg_idx }),
                }
            }
            out
        }
        None => header
            .samples
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.clone()))
            .collect(),
    };

    if config.uses_sample_expansion() && selected_samples.is_empty() {
        return Err(Error::NoSamplesForFormatColumn);
    }

    Ok(HeaderMeta {
        selected_samples,
        declared_info,
        flag_info,
        declared_format,
    })
}

fn write_tsv_header(config: &Config, meta: &HeaderMeta, out: &mut Vec<u8>) {
    if !config.include_header {
        return;
    }
    let mut first = true;
    for col in &config.columns {
        match (config.sample_mode, col) {
            (SampleMode::Wide, ColumnSpec::Format(key)) => {
                for (_, sample_name) in &meta.selected_samples {
                    if !first {
                        out.push(b'\t');
                    }
                    first = false;
                    out.extend_from_slice(sample_name.as_bytes());
                    out.push(b':');
                    out.extend_from_slice(key.as_bytes());
                }
            }
            _ => {
                if !first {
                    out.push(b'\t');
                }
                first = false;
                out.extend_from_slice(col.header_label().as_bytes());
            }
        }
    }
    out.push(b'\n');
}

fn lookup_info<'a>(
    info_field: &'a str,
    key: &str,
    is_flag: bool,
    missing_value: &'a str,
) -> &'a str {
    if info_field == "." || info_field.is_empty() {
        return if is_flag { "0" } else { missing_value };
    }
    for item in info_field.split(';') {
        if item.is_empty() {
            continue;
        }
        if let Some((k, v)) = item.split_once('=') {
            if k == key {
                if is_flag {
                    return "1";
                }
                return if v.is_empty() || v == "." {
                    missing_value
                } else {
                    v
                };
            }
        } else if item == key {
            return "1";
        }
    }
    if is_flag {
        "0"
    } else {
        missing_value
    }
}

fn lookup_format<'a>(
    format_field: &str,
    sample_field: &'a str,
    key: &str,
    missing_value: &'a str,
) -> &'a str {
    let Some(idx) = format_field.split(':').position(|k| k == key) else {
        return missing_value;
    };
    if sample_field == "." || sample_field.is_empty() {
        return missing_value;
    }
    match sample_field.split(':').nth(idx) {
        Some(v) if !v.is_empty() && v != "." => v,
        _ => missing_value,
    }
}

fn emit_record_rows(
    config: &Config,
    meta: &HeaderMeta,
    raw_line: &[u8],
    line_no: u64,
    rec_idx: u64,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let line = std::str::from_utf8(raw_line).map_err(|_| Error::InvalidUtf8 {
        line: line_no,
        record: rec_idx,
    })?;
    let cols: Vec<&str> = line.split('\t').collect();
    // vcfio already validated >= 8 columns and matching header column count
    let chrom = cols[0];
    let pos = cols[1];
    let id = cols[2];
    let ref_a = cols[3];
    let alt = cols[4];
    let qual = cols[5];
    let filter = cols[6];
    let info = cols[7];
    let format_col = cols.get(8).copied().unwrap_or("");
    let sample_cols = if cols.len() > 9 { &cols[9..] } else { &[] };

    let expand_long = config.sample_mode == SampleMode::Long && config.uses_sample_expansion();

    if expand_long {
        for &(hdr_idx, ref sample_name) in &meta.selected_samples {
            let sample_val = sample_cols.get(hdr_idx).copied().unwrap_or(".");
            for (ci, col) in config.columns.iter().enumerate() {
                if ci > 0 {
                    out.push(b'\t');
                }
                let val = match col {
                    ColumnSpec::Chrom => chrom,
                    ColumnSpec::Pos => pos,
                    ColumnSpec::Id => id,
                    ColumnSpec::Ref => ref_a,
                    ColumnSpec::Alt => alt,
                    ColumnSpec::Qual => qual,
                    ColumnSpec::Filter => filter,
                    ColumnSpec::Sample => sample_name.as_str(),
                    ColumnSpec::Info(k) => {
                        lookup_info(info, k, meta.flag_info.contains(k), &config.missing_value)
                    }
                    ColumnSpec::Format(k) => {
                        lookup_format(format_col, sample_val, k, &config.missing_value)
                    }
                };
                out.extend_from_slice(val.as_bytes());
            }
            out.push(b'\n');
        }
    } else {
        let mut first = true;
        for col in &config.columns {
            match col {
                ColumnSpec::Format(k) => {
                    for &(hdr_idx, _) in &meta.selected_samples {
                        if !first {
                            out.push(b'\t');
                        }
                        first = false;
                        let sample_val = sample_cols.get(hdr_idx).copied().unwrap_or(".");
                        let val = lookup_format(format_col, sample_val, k, &config.missing_value);
                        out.extend_from_slice(val.as_bytes());
                    }
                }
                _ => {
                    if !first {
                        out.push(b'\t');
                    }
                    first = false;
                    let val = match col {
                        ColumnSpec::Chrom => chrom,
                        ColumnSpec::Pos => pos,
                        ColumnSpec::Id => id,
                        ColumnSpec::Ref => ref_a,
                        ColumnSpec::Alt => alt,
                        ColumnSpec::Qual => qual,
                        ColumnSpec::Filter => filter,
                        ColumnSpec::Sample => "",
                        ColumnSpec::Info(k) => {
                            lookup_info(info, k, meta.flag_info.contains(k), &config.missing_value)
                        }
                        ColumnSpec::Format(_) => unreachable!(),
                    };
                    out.extend_from_slice(val.as_bytes());
                }
            }
        }
        out.push(b'\n');
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Single-pass push-streaming engine (`VcfQueryStream`)
// ---------------------------------------------------------------------------

/// Streaming plain-text VCF 4.x → TSV extractor (`moonwater.vcf-query@0.1.0`).
pub struct VcfQueryStream {
    config: Config,
    decoder: PushVcfDecoder,
    meta: Option<HeaderMeta>,
    header_emitted: bool,
    records_emitted: u64,
}

impl VcfQueryStream {
    /// Construct a new streaming VCF query extractor.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            decoder: PushVcfDecoder::with_limits(limits),
            meta: None,
            header_emitted: false,
            records_emitted: 0,
        })
    }

    /// Push a chunk of plain-text VCF bytes, appending emitted TSV rows to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let meta_slot = &mut self.meta;
        let header_emitted = &mut self.header_emitted;
        let records_emitted = &mut self.records_emitted;

        self.decoder
            .push(chunk, &mut |hdr, _rec, raw_line, line_no, rec_idx| {
                if meta_slot.is_none() {
                    let meta = build_header_meta(hdr, config)?;
                    if !*header_emitted {
                        write_tsv_header(config, &meta, out);
                        *header_emitted = true;
                    }
                    *meta_slot = Some(meta);
                }
                let meta = meta_slot.as_ref().unwrap();
                emit_record_rows(config, meta, raw_line, line_no, rec_idx, out)?;
                *records_emitted += 1;
                Ok(())
            })
            .map_err(|e| match e {
                PushVcfError::Decode(ve) => Error::VcfIo(ve),
                PushVcfError::Callback(ce) => ce,
            })
    }

    /// Signal EOF, flush any final trailing line, validate header-only VCFs,
    /// and return total input variant records processed.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<u64, Error> {
        let config = &self.config;
        let meta_slot = &mut self.meta;
        let header_emitted = &mut self.header_emitted;
        let records_emitted = &mut self.records_emitted;

        let hdr = self
            .decoder
            .finish(&mut |hdr, _rec, raw_line, line_no, rec_idx| {
                if meta_slot.is_none() {
                    let meta = build_header_meta(hdr, config)?;
                    if !*header_emitted {
                        write_tsv_header(config, &meta, out);
                        *header_emitted = true;
                    }
                    *meta_slot = Some(meta);
                }
                let meta = meta_slot.as_ref().unwrap();
                emit_record_rows(config, meta, raw_line, line_no, rec_idx, out)?;
                *records_emitted += 1;
                Ok(())
            })
            .map_err(|e| match e {
                PushVcfError::Decode(ve) => Error::VcfIo(ve),
                PushVcfError::Callback(ce) => ce,
            })?;

        // Handle header-only (0-record) VCF cleanly
        if meta_slot.is_none() {
            let meta = build_header_meta(&hdr, config)?;
            if !*header_emitted {
                write_tsv_header(config, &meta, out);
            }
            let _ = (&meta.declared_info, &meta.declared_format);
        }

        Ok(self.records_emitted)
    }
}

/// Stream-extract a TSV table from any `Read` into any `Write`.
pub fn query_vcf<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<u64, Error> {
    let mut stream = VcfQueryStream::new(config.clone(), *limits)?;
    let mut in_buf = [0u8; 64 * 1024];
    let mut out_buf = Vec::with_capacity(64 * 1024);
    loop {
        let n = reader.read(&mut in_buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        stream.push(&in_buf[..n], &mut out_buf)?;
        if !out_buf.is_empty() {
            writer.write_all(&out_buf).map_err(Error::Io)?;
            out_buf.clear();
        }
    }
    let total = stream.finish(&mut out_buf)?;
    if !out_buf.is_empty() {
        writer.write_all(&out_buf).map_err(Error::Io)?;
    }
    writer.flush().map_err(Error::Io)?;
    Ok(total)
}

/// Convenience helper for in-memory byte slices.
pub fn query_vcf_bytes(input: &[u8], config: &Config, limits: &Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    query_vcf(input, &mut out, config, limits)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MULTI_SAMPLE_VCF: &[u8] = b"\
##fileformat=VCFv4.2
##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Total Depth\">
##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description=\"Somatic event\">
##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">
##FORMAT=<ID=GQ,Number=1,Type=Integer,Description=\"Genotype Quality\">
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tTUMOR\tNORMAL
chr1\t100\trs1\tA\tG\t99\tPASS\tDP=42;SOMATIC\tGT:GQ\t0/1:60\t0/0:55
chr1\t200\t.\tC\tT\t30\tLowQual\tDP=12\tGT:GQ\t1/1\t./.:.
";

    #[test]
    fn extracts_long_mode_with_explicit_sample_column_and_flag_info() {
        let cfg = parse_config(
            br#"{"columns":["CHROM","POS","SAMPLE","INFO/DP","INFO/SOMATIC","FORMAT/GT","FORMAT/GQ"],"sampleMode":"long","missingValue":"NA"}"#,
        )
        .unwrap();
        let out = query_vcf_bytes(MULTI_SAMPLE_VCF, &cfg, &Limits::default()).unwrap();
        let expected = "\
CHROM\tPOS\tSAMPLE\tINFO/DP\tINFO/SOMATIC\tFORMAT/GT\tFORMAT/GQ
chr1\t100\tTUMOR\t42\t1\t0/1\t60
chr1\t100\tNORMAL\t42\t1\t0/0\t55
chr1\t200\tTUMOR\t12\t0\t1/1\tNA
chr1\t200\tNORMAL\t12\t0\t./.\tNA
";
        assert_eq!(std::str::from_utf8(&out).unwrap(), expected);
    }

    #[test]
    fn extracts_wide_mode_and_reordered_sample_subset() {
        let cfg = parse_config(
            br#"{"columns":["CHROM","POS","REF","ALT","FORMAT/GT","FORMAT/GQ"],"sampleMode":"wide","samples":["NORMAL","TUMOR"]}"#,
        )
        .unwrap();
        let out = query_vcf_bytes(MULTI_SAMPLE_VCF, &cfg, &Limits::default()).unwrap();
        let expected = "\
CHROM\tPOS\tREF\tALT\tNORMAL:GT\tTUMOR:GT\tNORMAL:GQ\tTUMOR:GQ
chr1\t100\tA\tG\t0/0\t0/1\t55\t60
chr1\t200\tC\tT\t./.\t1/1\t.\t.
";
        assert_eq!(std::str::from_utf8(&out).unwrap(), expected);
    }

    #[test]
    fn rejects_invalid_config_missing_samples_and_undeclared_tags() {
        assert!(parse_config(br#"{"columns":[]}"#).unwrap_err().is_config());
        assert!(
            parse_config(br#"{"columns":["SAMPLE"],"sampleMode":"wide"}"#)
                .unwrap_err()
                .is_config()
        );
        assert!(parse_config(br#"{"unknown":true}"#)
            .unwrap_err()
            .is_config());

        let sites_only = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t.\tPASS\t.\n";
        let fmt_cfg = parse_config(br#"{"columns":["CHROM","FORMAT/GT"]}"#).unwrap();
        let err = query_vcf_bytes(sites_only, &fmt_cfg, &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "no_samples_for_format_column");
        assert_eq!(err.exit_code(), 2);

        let unk_sample =
            parse_config(br#"{"columns":["CHROM","FORMAT/GT"],"samples":["NOPE"]}"#).unwrap();
        let err = query_vcf_bytes(MULTI_SAMPLE_VCF, &unk_sample, &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "unknown_sample");

        let strict_tag =
            parse_config(br#"{"columns":["CHROM","INFO/UNDECLARED"],"allowUndeclaredTags":false}"#)
                .unwrap();
        let err = query_vcf_bytes(MULTI_SAMPLE_VCF, &strict_tag, &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "undeclared_tag");
    }

    #[test]
    fn chunk_invariance_from_1_byte_to_full() {
        let cfg =
            parse_config(br#"{"columns":["CHROM","POS","SAMPLE","INFO/SOMATIC","FORMAT/GT"]}"#)
                .unwrap();
        let expected = query_vcf_bytes(MULTI_SAMPLE_VCF, &cfg, &Limits::default()).unwrap();
        for chunk_sz in [1usize, 3, 7, 19, 64, MULTI_SAMPLE_VCF.len()] {
            let mut stream = VcfQueryStream::new(cfg.clone(), Limits::default()).unwrap();
            let mut out = Vec::new();
            for chunk in MULTI_SAMPLE_VCF.chunks(chunk_sz) {
                stream.push(chunk, &mut out).unwrap();
            }
            stream.finish(&mut out).unwrap();
            assert_eq!(out, expected, "chunk_sz={chunk_sz}");
        }
    }
}
