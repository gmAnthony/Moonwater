//! Moonwater Microtool: `moonwater.chrom-rename`
//! Version: `1.0.0`
//! Contract: `specs/tools/chrom-rename-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: none (pure Rust `std` only; 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `aliases` (materialize-index), `input` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `preserving`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_chrom_rename::{rename_chroms, Config, Format, Limits, UnmappedPolicy};
//!
//! let bed: &[u8] = b"NC_060925.1\t10\t50\tgeneA\nMT\t0\t20\tgeneM\n";
//! let aliases: &[u8] = b"NC_060925.1\tchr1\nMT\tchrM\n";
//! let config = Config::with_unmapped_policy(Format::Bed, UnmappedPolicy::Reject);
//! let mut out = Vec::new();
//! let report = rename_chroms(bed, aliases, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_renamed, 2);
//! assert_eq!(out, b"chr1\t10\t50\tgeneA\nchrM\t0\t20\tgeneM\n");
//! # Ok::<(), moonwater_chrom_rename::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, BufRead, Write};

const MAGIC_LEN: usize = 6;

const VCF_FIXED_HEADER_COLS: [&[u8]; 8] = [
    b"#CHROM", b"POS", b"ID", b"REF", b"ALT", b"QUAL", b"FILTER", b"INFO",
];

/// Explicit input and output genomics format (never auto-detected or sniffed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Bed,
    Vcf,
    Gff,
    ChromSizes,
}

impl Format {
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Bed => "bed",
            Format::Vcf => "vcf",
            Format::Gff => "gff",
            Format::ChromSizes => "chrom_sizes",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "bed" => Ok(Format::Bed),
            "vcf" => Ok(Format::Vcf),
            "gff" => Ok(Format::Gff),
            "chrom_sizes" => Ok(Format::ChromSizes),
            other => Err(Error::InvalidConfig(format!(
                "unsupported format `{other}`; expected `bed`, `vcf`, `gff`, or `chrom_sizes`"
            ))),
        }
    }
}

/// Policy applied when a data record's contig is missing from `aliases`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnmappedPolicy {
    /// Fail closed (`unmapped_chrom`, exit code `2`, `0` output bytes) on any unmapped data record.
    #[default]
    Reject,
    /// Emit unmapped data records with their original contig name unchanged.
    Keep,
    /// Omit unmapped data records (and unmapped VCF `##contig` / GFF `##sequence-region` headers).
    Drop,
}

impl UnmappedPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            UnmappedPolicy::Reject => "reject",
            UnmappedPolicy::Keep => "keep",
            UnmappedPolicy::Drop => "drop",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "reject" => Ok(UnmappedPolicy::Reject),
            "keep" => Ok(UnmappedPolicy::Keep),
            "drop" => Ok(UnmappedPolicy::Drop),
            other => Err(Error::InvalidConfig(format!(
                "unsupported unmappedPolicy `{other}`; expected `reject`, `keep`, or `drop`"
            ))),
        }
    }
}

/// Typed scientific configuration (`schema.moonwater.chrom-rename.v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    pub unmapped_policy: UnmappedPolicy,
}

impl Config {
    /// Create a configuration for `format` with default `unmapped_policy = UnmappedPolicy::Reject`.
    pub const fn new(format: Format) -> Self {
        Self {
            format,
            unmapped_policy: UnmappedPolicy::Reject,
        }
    }

    /// Create a configuration with explicit `format` and `unmapped_policy`.
    pub const fn with_unmapped_policy(format: Format, unmapped_policy: UnmappedPolicy) -> Self {
        Self {
            format,
            unmapped_policy,
        }
    }
}

/// Defensive execution limits (never alter scientific outputs of valid inputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum length in bytes of any single line (excluding `\n`) in `aliases` or `input`.
    pub max_line_bytes: usize,
    /// Maximum alias rows in `aliases` and maximum data records in `input` (checked independently).
    pub max_records: usize,
    /// Maximum input bytes read per input port (`aliases` and `input` independently).
    pub max_input_bytes: usize,
    /// Maximum buffered output bytes emitted to `renamed`.
    pub max_output_bytes: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;
    pub const DEFAULT_MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;
    pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024 * 1024;

    pub const fn new(
        max_line_bytes: usize,
        max_records: usize,
        max_input_bytes: usize,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            max_line_bytes,
            max_records,
            max_input_bytes,
            max_output_bytes,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: Self::DEFAULT_MAX_LINE_BYTES,
            max_records: Self::DEFAULT_MAX_RECORDS,
            max_input_bytes: Self::DEFAULT_MAX_INPUT_BYTES,
            max_output_bytes: Self::DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

/// Summary counters returned after a successful `rename_chroms` execution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    pub alias_count: u64,
    pub records_read: u64,
    pub records_renamed: u64,
    pub records_kept_unmapped: u64,
    pub records_dropped: u64,
    pub header_contigs_rewritten: u64,
    pub header_contigs_dropped: u64,
}

/// Structured, PHI-safe error returned by `moonwater.chrom-rename`.
#[derive(Debug)]
pub enum Error {
    /// Invalid or incomplete JSON configuration (exit code `3`).
    InvalidConfig(String),
    /// Compressed container signature (gzip, bzip2, xz, zstd) at byte offset 0 (exit code `2`).
    CompressedInput { port: &'static str },
    /// Binary NUL or invalid control byte encountered in alias map (exit code `2`).
    BinaryInput { port: &'static str, line: u64 },
    /// Alias row does not have exactly 2 tab-separated columns (exit code `2`).
    InvalidAliasColumns { line: u64, found: usize },
    /// Alias `old_name` or `new_name` is empty or contains whitespace/invalid characters (exit code `2`).
    InvalidAliasName { line: u64 },
    /// Duplicate `old_name` key in `aliases` (exit code `2`).
    DuplicateAliasKey { line: u64 },
    /// Malformed input data or header line (exit code `2`).
    MalformedInput {
        kind: &'static str,
        message: &'static str,
        line: Option<u64>,
        record: Option<u64>,
    },
    /// Data record contig missing from `aliases` under `unmappedPolicy == "reject"` (exit code `2`).
    UnmappedChrom { line: u64, record: u64 },
    /// Renaming produced duplicate output contig names in `chrom_sizes` (exit code `2`).
    DuplicateOutputChrom { line: u64, record: u64 },
    /// Input line exceeded `Limits::max_line_bytes` (exit code `4`).
    LineTooLong {
        port: &'static str,
        line: u64,
        limit: usize,
    },
    /// Record or alias count exceeded `Limits::max_records` (exit code `4`).
    TooManyRecords {
        port: &'static str,
        line: u64,
        record: u64,
        limit: usize,
    },
    /// Input stream exceeded `Limits::max_input_bytes` (exit code `4`).
    InputTooLarge { port: &'static str, limit: usize },
    /// Output buffer exceeded `Limits::max_output_bytes` (exit code `4`).
    OutputTooLarge { limit: usize },
    /// Host I/O error (exit code `1`).
    Io(io::Error),
}

impl Error {
    pub const fn is_config(&self) -> bool {
        matches!(self, Error::InvalidConfig(_))
    }

    pub const fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::LineTooLong { .. }
                | Error::TooManyRecords { .. }
                | Error::InputTooLarge { .. }
                | Error::OutputTooLarge { .. }
        )
    }

    pub const fn is_io(&self) -> bool {
        matches!(self, Error::Io(_))
    }

    /// Contract exit code (`1` = I/O, `2` = input, `3` = config, `4` = limit).
    pub const fn exit_code(&self) -> u8 {
        if self.is_io() {
            1
        } else if self.is_config() {
            3
        } else if self.is_limit() {
            4
        } else {
            2
        }
    }

    /// Machine-readable ADR-0010 error kind identifier.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::CompressedInput { .. } => "compressed_input",
            Error::BinaryInput { .. } => "binary_input",
            Error::InvalidAliasColumns { .. } => "invalid_alias_columns",
            Error::InvalidAliasName { .. } => "invalid_alias_name",
            Error::DuplicateAliasKey { .. } => "duplicate_alias_key",
            Error::MalformedInput { kind, .. } => kind,
            Error::UnmappedChrom { .. } => "unmapped_chrom",
            Error::DuplicateOutputChrom { .. } => "duplicate_output_chrom",
            Error::LineTooLong { .. } => "line_too_long",
            Error::TooManyRecords { .. } => "too_many_records",
            Error::InputTooLarge { .. } => "input_too_large",
            Error::OutputTooLarge { .. } => "output_too_large",
            Error::Io(_) => "io_error",
        }
    }

    /// Input port associated with the error, when applicable.
    pub const fn port(&self) -> Option<&'static str> {
        match self {
            Error::CompressedInput { port }
            | Error::BinaryInput { port, .. }
            | Error::LineTooLong { port, .. }
            | Error::TooManyRecords { port, .. }
            | Error::InputTooLarge { port, .. } => Some(*port),
            Error::InvalidAliasColumns { .. }
            | Error::InvalidAliasName { .. }
            | Error::DuplicateAliasKey { .. } => Some("aliases"),
            Error::MalformedInput { .. }
            | Error::UnmappedChrom { .. }
            | Error::DuplicateOutputChrom { .. } => Some("input"),
            Error::InvalidConfig(_) | Error::OutputTooLarge { .. } | Error::Io(_) => None,
        }
    }

    /// 1-based line number associated with the error, when applicable.
    pub const fn line(&self) -> Option<u64> {
        match self {
            Error::CompressedInput { .. } => Some(1),
            Error::BinaryInput { line, .. }
            | Error::InvalidAliasColumns { line, .. }
            | Error::InvalidAliasName { line }
            | Error::DuplicateAliasKey { line }
            | Error::UnmappedChrom { line, .. }
            | Error::DuplicateOutputChrom { line, .. }
            | Error::LineTooLong { line, .. }
            | Error::TooManyRecords { line, .. } => Some(*line),
            Error::MalformedInput { line, .. } => *line,
            Error::InvalidConfig(_)
            | Error::InputTooLarge { .. }
            | Error::OutputTooLarge { .. }
            | Error::Io(_) => None,
        }
    }

    /// 0-based record index associated with the error, when applicable.
    pub const fn record(&self) -> Option<u64> {
        match self {
            Error::UnmappedChrom { record, .. }
            | Error::DuplicateOutputChrom { record, .. }
            | Error::TooManyRecords { record, .. } => Some(*record),
            Error::MalformedInput { record, .. } => *record,
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => f.write_str(msg),
            Error::CompressedInput { port } => write!(
                f,
                "port `{port}` is compressed (gzip, bzip2, xz, or zstd signature); decompress before renaming"
            ),
            Error::BinaryInput { port, line } => write!(
                f,
                "port `{port}` contains binary/NUL bytes (line {line})"
            ),
            Error::InvalidAliasColumns { line, found } => write!(
                f,
                "port `aliases` line {line} must have exactly 2 tab-separated columns (<old_name>\\t<new_name>), found {found}"
            ),
            Error::InvalidAliasName { line } => write!(
                f,
                "port `aliases` line {line} contains empty, whitespace, or non-printable contig name"
            ),
            Error::DuplicateAliasKey { line } => write!(
                f,
                "port `aliases` line {line} contains duplicate old_name key"
            ),
            Error::MalformedInput {
                message,
                line,
                record,
                ..
            } => {
                f.write_str(message)?;
                if let Some(l) = line {
                    write!(f, " (line {l})")?;
                }
                if let Some(r) = record {
                    write!(f, " (record {r})")?;
                }
                Ok(())
            }
            Error::UnmappedChrom { line, record } => write!(
                f,
                "contig in data record is missing from `aliases` under unmappedPolicy=\"reject\" (line {line}, record {record})"
            ),
            Error::DuplicateOutputChrom { line, record } => write!(
                f,
                "renaming produced a duplicate output contig name in chrom_sizes (line {line}, record {record})"
            ),
            Error::LineTooLong { port, line, limit } => write!(
                f,
                "port `{port}` line {line} exceeds max_line_bytes limit ({limit} bytes)"
            ),
            Error::TooManyRecords {
                port,
                line,
                record,
                limit,
            } => write!(
                f,
                "port `{port}` exceeds max_records limit ({limit}) at line {line} (record {record})"
            ),
            Error::InputTooLarge { port, limit } => write!(
                f,
                "port `{port}` exceeds max_input_bytes limit ({limit} bytes)"
            ),
            Error::OutputTooLarge { limit } => write!(
                f,
                "renamed output exceeds max_output_bytes limit ({limit} bytes)"
            ),
            Error::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

/// Parse strict scientific configuration JSON (`schema.moonwater.chrom-rename.v1`).
///
/// Requires explicit `"format"` (`"bed" | "vcf" | "gff" | "chrom_sizes"`).
/// Optional `"unmappedPolicy"` (`"reject" | "keep" | "drop"`, default `"reject"`).
/// Rejects unknown keys, duplicate keys, wrong types, or trailing tokens.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let mut parser = JsonParser::new(text.as_bytes());
    parser.skip_ws();
    parser.expect_byte(b'{', "config must be a JSON object")?;
    parser.skip_ws();

    let mut format: Option<Format> = None;
    let mut unmapped_policy: Option<UnmappedPolicy> = None;
    let mut seen_keys: HashSet<String> = HashSet::new();

    if parser.peek() != Some(b'}') {
        loop {
            parser.skip_ws();
            let key = parser.parse_string()?;
            if !seen_keys.insert(key.clone()) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            parser.skip_ws();
            parser.expect_byte(b':', "expected `:` after config key")?;
            parser.skip_ws();
            match key.as_str() {
                "format" => {
                    let val = parser.parse_string()?;
                    format = Some(Format::parse(&val)?);
                }
                "unmappedPolicy" => {
                    let val = parser.parse_string()?;
                    unmapped_policy = Some(UnmappedPolicy::parse(&val)?);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`; expected `format` or `unmappedPolicy`"
                    )));
                }
            }
            parser.skip_ws();
            match parser.peek() {
                Some(b',') => {
                    parser.pos += 1;
                }
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config JSON object".to_string(),
                    ));
                }
            }
        }
    }

    parser.expect_byte(b'}', "expected closing `}` in config JSON")?;
    parser.skip_ws();
    if parser.pos != parser.src.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing characters after config JSON object".to_string(),
        ));
    }

    let format = format.ok_or_else(|| {
        Error::InvalidConfig(
            "missing required config field `format` (`bed`, `vcf`, `gff`, or `chrom_sizes`)"
                .to_string(),
        )
    })?;

    Ok(Config {
        format,
        unmapped_policy: unmapped_policy.unwrap_or(UnmappedPolicy::Reject),
    })
}

/// Rename chromosomes/contigs in `input` according to `aliases` and `config`,
/// writing the canonical `\n`-terminated output to `writer`.
///
/// Output is buffered (bounded by `limits.max_output_bytes`) and flushed only
/// after the entire input succeeds, guaranteeing strictly `0` bytes written to
/// `writer` on any error (`unmapped_chrom`, `duplicate_output_chrom`,
/// malformed input, compressed input, or limit violation).
pub fn rename_chroms<R1: BufRead, R2: BufRead, W: Write>(
    input: R1,
    aliases: R2,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<Report, Error> {
    let alias_map = parse_aliases(aliases, limits)?;
    let mut report = Report {
        alias_count: alias_map.len() as u64,
        ..Report::default()
    };

    let mut out = OutputBuffer::new(limits.max_output_bytes);
    let mut reader = BoundedLineReader::new(input, "input", limits);
    reader.check_leading_magic()?;

    let mut engine = FormatEngine::new(config.format);
    let mut line = Vec::new();
    while !engine.is_stopped() && reader.read_line(&mut line)? {
        let line_no = reader.line_number;
        engine.process_line(
            &line,
            line_no,
            &alias_map,
            config,
            limits,
            &mut out,
            &mut report,
        )?;
    }
    engine.finish()?;

    if !out.buf.is_empty() {
        writer.write_all(&out.buf).map_err(Error::Io)?;
    }
    Ok(report)
}

enum VcfHeaderPhase {
    NeedFileFormat,
    InHeader,
    InBody { header_cols: usize },
}

enum FormatEngine {
    Bed,
    Vcf(VcfHeaderPhase),
    Gff { reached_fasta: bool },
    ChromSizes { seen_output_chroms: HashSet<String> },
}

impl FormatEngine {
    fn new(format: Format) -> Self {
        match format {
            Format::Bed => FormatEngine::Bed,
            Format::Vcf => FormatEngine::Vcf(VcfHeaderPhase::NeedFileFormat),
            Format::Gff => FormatEngine::Gff {
                reached_fasta: false,
            },
            Format::ChromSizes => FormatEngine::ChromSizes {
                seen_output_chroms: HashSet::new(),
            },
        }
    }

    fn is_stopped(&self) -> bool {
        matches!(
            self,
            FormatEngine::Gff {
                reached_fasta: true
            }
        )
    }

    fn can_flush_output(&self) -> bool {
        !matches!(
            self,
            FormatEngine::Vcf(VcfHeaderPhase::NeedFileFormat | VcfHeaderPhase::InHeader)
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn process_line(
        &mut self,
        line: &[u8],
        line_no: u64,
        aliases: &HashMap<String, String>,
        config: &Config,
        limits: &Limits,
        out: &mut OutputBuffer,
        report: &mut Report,
    ) -> Result<(), Error> {
        match self {
            FormatEngine::Bed => {
                process_bed_line(line, line_no, aliases, config, limits, out, report)
            }
            FormatEngine::Vcf(state) => {
                process_vcf_line(state, line, line_no, aliases, config, limits, out, report)
            }
            FormatEngine::Gff { reached_fasta } => process_gff_line(
                reached_fasta,
                line,
                line_no,
                aliases,
                config,
                limits,
                out,
                report,
            ),
            FormatEngine::ChromSizes { seen_output_chroms } => process_chrom_sizes_line(
                seen_output_chroms,
                line,
                line_no,
                aliases,
                config,
                limits,
                out,
                report,
            ),
        }
    }

    fn finish(&self) -> Result<(), Error> {
        match self {
            FormatEngine::Vcf(VcfHeaderPhase::NeedFileFormat) => Err(Error::MalformedInput {
                kind: "missing_fileformat",
                message: "VCF input is missing required `##fileformat=VCFv...` header line",
                line: None,
                record: None,
            }),
            FormatEngine::Vcf(VcfHeaderPhase::InHeader) => Err(Error::MalformedInput {
                kind: "missing_header",
                message: "VCF input is missing required `#CHROM` column header line",
                line: None,
                record: None,
            }),
            _ => Ok(()),
        }
    }
}

struct RenameInputState {
    config: Config,
    limits: Limits,
    aliases: HashMap<String, String>,
    engine: FormatEngine,
    out: OutputBuffer,
    report: Report,
    bytes_read: usize,
    prefix: [u8; MAGIC_LEN],
    prefix_len: usize,
    magic_checked: bool,
    pending: Vec<u8>,
    line_number: u64,
}

impl RenameInputState {
    fn feed_slice(
        &mut self,
        mut slice: &[u8],
        count_bytes: bool,
        dst: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let cap = self.limits.max_line_bytes;
        while !slice.is_empty() && !self.engine.is_stopped() {
            match slice.iter().position(|&b| b == b'\n') {
                Some(nl) => {
                    if count_bytes {
                        add_bytes_checked(
                            &mut self.bytes_read,
                            self.limits.max_input_bytes,
                            "input",
                            nl + 1,
                        )?;
                    }
                    let new_len = self.pending.len().checked_add(nl).ok_or_else(|| {
                        self.line_number += 1;
                        Error::LineTooLong {
                            port: "input",
                            line: self.line_number,
                            limit: cap,
                        }
                    })?;
                    if new_len > cap {
                        self.line_number += 1;
                        return Err(Error::LineTooLong {
                            port: "input",
                            line: self.line_number,
                            limit: cap,
                        });
                    }
                    self.pending.extend_from_slice(&slice[..nl]);
                    slice = &slice[nl + 1..];
                    strip_trailing_cr(&mut self.pending);
                    self.line_number += 1;
                    let mut line = std::mem::take(&mut self.pending);
                    let res = self.engine.process_line(
                        &line,
                        self.line_number,
                        &self.aliases,
                        &self.config,
                        &self.limits,
                        &mut self.out,
                        &mut self.report,
                    );
                    line.clear();
                    self.pending = line;
                    res?;
                    if self.engine.can_flush_output() {
                        self.out.drain_into(dst);
                    }
                }
                None => {
                    if count_bytes {
                        add_bytes_checked(
                            &mut self.bytes_read,
                            self.limits.max_input_bytes,
                            "input",
                            slice.len(),
                        )?;
                    }
                    let new_len = self.pending.len().checked_add(slice.len()).ok_or_else(|| {
                        self.line_number += 1;
                        Error::LineTooLong {
                            port: "input",
                            line: self.line_number,
                            limit: cap,
                        }
                    })?;
                    if new_len > cap {
                        self.line_number += 1;
                        return Err(Error::LineTooLong {
                            port: "input",
                            line: self.line_number,
                            limit: cap,
                        });
                    }
                    self.pending.extend_from_slice(slice);
                    break;
                }
            }
        }
        Ok(())
    }

    fn push(&mut self, mut chunk: &[u8], dst: &mut Vec<u8>) -> Result<(), Error> {
        if self.engine.is_stopped() || chunk.is_empty() {
            return Ok(());
        }
        if !self.magic_checked {
            let need = MAGIC_LEN - self.prefix_len;
            let take = chunk.len().min(need);
            add_bytes_checked(
                &mut self.bytes_read,
                self.limits.max_input_bytes,
                "input",
                take,
            )?;
            self.prefix[self.prefix_len..self.prefix_len + take].copy_from_slice(&chunk[..take]);
            self.prefix_len += take;
            chunk = &chunk[take..];
            if self.prefix_len < MAGIC_LEN {
                return Ok(());
            }
            if looks_compressed(&self.prefix) {
                return Err(Error::CompressedInput { port: "input" });
            }
            self.magic_checked = true;
            let pref = self.prefix;
            self.feed_slice(&pref, false, dst)?;
            if self.engine.is_stopped() {
                return Ok(());
            }
        }
        if !chunk.is_empty() {
            self.feed_slice(chunk, true, dst)?;
        }
        Ok(())
    }

    fn finish(mut self, dst: &mut Vec<u8>) -> Result<Report, Error> {
        if !self.magic_checked {
            if looks_compressed(&self.prefix[..self.prefix_len]) {
                return Err(Error::CompressedInput { port: "input" });
            }
            self.magic_checked = true;
            let pref = self.prefix;
            let len = self.prefix_len;
            self.feed_slice(&pref[..len], false, dst)?;
        }
        if !self.engine.is_stopped() && !self.pending.is_empty() {
            strip_trailing_cr(&mut self.pending);
            self.line_number += 1;
            let line = std::mem::take(&mut self.pending);
            self.engine.process_line(
                &line,
                self.line_number,
                &self.aliases,
                &self.config,
                &self.limits,
                &mut self.out,
                &mut self.report,
            )?;
        }
        self.engine.finish()?;
        self.out.drain_into(dst);
        Ok(self.report)
    }
}

enum RenameStreamPhase {
    ReceivingAliases {
        config: Config,
        limits: Limits,
        aliases_buf: Vec<u8>,
    },
    StreamingInput(Box<RenameInputState>),
    Finished(Report),
    Poisoned,
}

/// Push-based incremental `moonwater.chrom-rename` session (`moonwater-stream-v1`).
///
/// Ingests and parses port `aliases` on [`Self::end_aliases`], then streams port
/// `input` line-by-line across all 4 formats (`bed`, `vcf`, `gff`, `chrom_sizes`)
/// emitting renamed lines incrementally during [`Self::push_input`].
pub struct ChromRenameStream {
    phase: RenameStreamPhase,
}

impl ChromRenameStream {
    /// Construct a new push-streaming chromosome renamer session.
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            phase: RenameStreamPhase::ReceivingAliases {
                config,
                limits,
                aliases_buf: Vec::new(),
            },
        }
    }

    /// Push a chunk of plain-text 2-column alias map bytes to port `aliases`.
    pub fn push_aliases(&mut self, chunk: &[u8]) -> Result<(), Error> {
        match &mut self.phase {
            RenameStreamPhase::ReceivingAliases {
                limits,
                aliases_buf,
                ..
            } => {
                let next_len =
                    aliases_buf
                        .len()
                        .checked_add(chunk.len())
                        .ok_or(Error::InputTooLarge {
                            port: "aliases",
                            limit: limits.max_input_bytes,
                        })?;
                if next_len > limits.max_input_bytes {
                    return Err(Error::InputTooLarge {
                        port: "aliases",
                        limit: limits.max_input_bytes,
                    });
                }
                aliases_buf.extend_from_slice(chunk);
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "cannot push port `aliases` after aliases EOF".to_string(),
            )),
        }
    }

    /// Signal EOF on port `aliases`, validate and index the alias map, drop the
    /// raw alias bytes, and prepare to stream port `input`.
    pub fn end_aliases(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, RenameStreamPhase::Poisoned);
        match phase {
            RenameStreamPhase::ReceivingAliases {
                config,
                limits,
                aliases_buf,
            } => {
                let aliases = parse_aliases(aliases_buf.as_slice(), &limits)?;
                drop(aliases_buf);
                let report = Report {
                    alias_count: aliases.len() as u64,
                    ..Report::default()
                };
                self.phase = RenameStreamPhase::StreamingInput(Box::new(RenameInputState {
                    engine: FormatEngine::new(config.format),
                    out: OutputBuffer::new(limits.max_output_bytes),
                    config,
                    limits,
                    aliases,
                    report,
                    bytes_read: 0,
                    prefix: [0u8; MAGIC_LEN],
                    prefix_len: 0,
                    magic_checked: false,
                    pending: Vec::new(),
                    line_number: 0,
                }));
                Ok(())
            }
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `aliases` has already reached EOF".to_string(),
                ))
            }
        }
    }

    /// Push a chunk of plain-text genomic records to port `input`, appending
    /// newly renamed lines incrementally to `out`.
    pub fn push_input(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, RenameStreamPhase::Poisoned);
        match phase {
            RenameStreamPhase::StreamingInput(mut state) => {
                state.push(chunk, out)?;
                self.phase = RenameStreamPhase::StreamingInput(state);
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "port `input` is not active".to_string(),
            )),
        }
    }

    /// Signal EOF on port `input`, validate any trailing line and format EOF
    /// invariants, flush remaining output into `out`, and record the final [`Report`].
    pub fn end_input(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, RenameStreamPhase::Poisoned);
        match phase {
            RenameStreamPhase::StreamingInput(state) => {
                let report = state.finish(out)?;
                self.phase = RenameStreamPhase::Finished(report);
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "port `input` is not active".to_string(),
            )),
        }
    }

    /// Return the final [`Report`] after both `aliases` and `input` reached EOF.
    pub fn finish(self) -> Result<Report, Error> {
        match self.phase {
            RenameStreamPhase::Finished(report) => Ok(report),
            _ => Err(Error::InvalidConfig(
                "cannot finish chrom-rename stream before both `aliases` and `input` reach EOF"
                    .to_string(),
            )),
        }
    }
}

fn parse_aliases<R: BufRead>(reader: R, limits: &Limits) -> Result<HashMap<String, String>, Error> {
    let mut lr = BoundedLineReader::new(reader, "aliases", limits);
    lr.check_leading_magic()?;

    let mut aliases: HashMap<String, String> = HashMap::new();
    let mut line_buf = Vec::new();

    while lr.read_line(&mut line_buf)? {
        let line_no = lr.line_number;
        if line_buf.contains(&0) {
            return Err(Error::BinaryInput {
                port: "aliases",
                line: line_no,
            });
        }
        if line_buf.is_empty() || line_buf.starts_with(b"#") {
            continue;
        }

        let mut cols = line_buf.split(|&b| b == b'\t');
        let Some(old_raw) = cols.next() else {
            return Err(Error::InvalidAliasColumns {
                line: line_no,
                found: 0,
            });
        };
        let Some(new_raw) = cols.next() else {
            return Err(Error::InvalidAliasColumns {
                line: line_no,
                found: 1,
            });
        };
        let extra = cols.count();
        if extra > 0 {
            return Err(Error::InvalidAliasColumns {
                line: line_no,
                found: 2 + extra,
            });
        }

        if !is_valid_chrom(old_raw) || !is_valid_chrom(new_raw) {
            return Err(Error::InvalidAliasName { line: line_no });
        }

        let count = aliases.len();
        if count >= limits.max_records {
            return Err(Error::TooManyRecords {
                port: "aliases",
                line: line_no,
                record: count as u64,
                limit: limits.max_records,
            });
        }

        let old_str = std::str::from_utf8(old_raw).expect("validated ASCII");
        let new_str = std::str::from_utf8(new_raw).expect("validated ASCII");
        if aliases.contains_key(old_str) {
            return Err(Error::DuplicateAliasKey { line: line_no });
        }
        aliases.insert(old_str.to_string(), new_str.to_string());
    }

    Ok(aliases)
}

#[allow(clippy::too_many_arguments)]
fn process_bed_line(
    line: &[u8],
    line_no: u64,
    aliases: &HashMap<String, String>,
    config: &Config,
    limits: &Limits,
    out: &mut OutputBuffer,
    report: &mut Report,
) -> Result<(), Error> {
    if line.is_empty() || is_bed_comment_or_header(line) {
        return out.push_line(line);
    }

    let rec_idx = report.records_read;
    let mut fields = line.split(|&b| b == b'\t');
    let chrom = fields.next().ok_or(Error::MalformedInput {
        kind: "too_few_fields",
        message: "BED line must have at least 3 tab-separated fields",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;
    let start_raw = fields.next().ok_or(Error::MalformedInput {
        kind: "too_few_fields",
        message: "BED line must have at least 3 tab-separated fields",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;
    let end_raw = fields.next().ok_or(Error::MalformedInput {
        kind: "too_few_fields",
        message: "BED line must have at least 3 tab-separated fields",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;

    if !is_valid_chrom(chrom) {
        return Err(Error::MalformedInput {
            kind: "invalid_chrom",
            message: "BED chromosome name must be non-empty printable ASCII without whitespace",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }
    let start = parse_u64_strict(start_raw).ok_or(Error::MalformedInput {
        kind: "invalid_start",
        message: "BED start coordinate must be an unsigned integer",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;
    let end = parse_u64_strict(end_raw).ok_or(Error::MalformedInput {
        kind: "invalid_end",
        message: "BED end coordinate must be an unsigned integer",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;
    if start >= end {
        return Err(Error::MalformedInput {
            kind: "empty_or_inverted_interval",
            message: "BED interval must satisfy 0 <= start < end",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }

    if rec_idx >= limits.max_records as u64 {
        return Err(Error::TooManyRecords {
            port: "input",
            line: line_no,
            record: rec_idx,
            limit: limits.max_records,
        });
    }
    report.records_read += 1;

    let chrom_str = std::str::from_utf8(chrom).expect("validated ASCII");
    let suffix = &line[chrom.len()..];
    emit_rewritten_record(
        chrom_str,
        suffix,
        line,
        aliases,
        config.unmapped_policy,
        line_no,
        rec_idx,
        out,
        report,
    )
}

#[allow(clippy::too_many_arguments)]
fn process_vcf_line(
    state: &mut VcfHeaderPhase,
    line: &[u8],
    line_no: u64,
    aliases: &HashMap<String, String>,
    config: &Config,
    limits: &Limits,
    out: &mut OutputBuffer,
    report: &mut Report,
) -> Result<(), Error> {
    match state {
        VcfHeaderPhase::NeedFileFormat => {
            if line.is_empty() {
                return Ok(());
            }
            let Some(fmt) = line.strip_prefix(b"##fileformat=") else {
                return Err(Error::MalformedInput {
                    kind: "missing_fileformat",
                    message: "VCF input must start with `##fileformat=VCFv...`",
                    line: Some(line_no),
                    record: None,
                });
            };
            if !fmt.starts_with(b"VCFv") || fmt.len() <= b"VCFv".len() || !is_valid_chrom(fmt) {
                return Err(Error::MalformedInput {
                    kind: "missing_fileformat",
                    message: "invalid VCF `##fileformat=` header value",
                    line: Some(line_no),
                    record: None,
                });
            }
            out.push_line(line)?;
            *state = VcfHeaderPhase::InHeader;
            Ok(())
        }
        VcfHeaderPhase::InHeader => {
            if line.is_empty() {
                return Err(Error::MalformedInput {
                    kind: "empty_line",
                    message: "unexpected empty line in VCF header",
                    line: Some(line_no),
                    record: None,
                });
            }
            if line.starts_with(b"##") {
                if line.starts_with(b"##contig=<") && line.ends_with(b">") {
                    return rewrite_vcf_contig_header(
                        line,
                        aliases,
                        config.unmapped_policy,
                        out,
                        report,
                    );
                }
                return out.push_line(line);
            }
            if line.starts_with(b"#") {
                let cols = validate_vcf_column_header(line, line_no)?;
                out.push_line(line)?;
                *state = VcfHeaderPhase::InBody { header_cols: cols };
                return Ok(());
            }
            Err(Error::MalformedInput {
                kind: "missing_header",
                message: "VCF data record appeared before `#CHROM` header line",
                line: Some(line_no),
                record: None,
            })
        }
        VcfHeaderPhase::InBody { header_cols } => {
            let header_cols = *header_cols;
            let rec_idx = report.records_read;
            if line.is_empty() {
                return Err(Error::MalformedInput {
                    kind: "empty_line",
                    message: "unexpected empty line in VCF body",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }
            if line.starts_with(b"#") {
                return Err(Error::MalformedInput {
                    kind: "invalid_header",
                    message: "unexpected `#` header line inside VCF body",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }

            let mut chrom: &[u8] = &[];
            let mut pos_raw: &[u8] = &[];
            let mut ref_col: &[u8] = &[];
            let mut alt_col: &[u8] = &[];
            let mut found: usize = 0;
            for col in line.split(|&b| b == b'\t') {
                match found {
                    0 => chrom = col,
                    1 => pos_raw = col,
                    3 => ref_col = col,
                    4 => alt_col = col,
                    _ => {}
                }
                found += 1;
            }

            if found < 8 {
                return Err(Error::MalformedInput {
                    kind: "too_few_fields",
                    message: "VCF data line must have at least 8 tab-separated fields",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }
            if found != header_cols {
                return Err(Error::MalformedInput {
                    kind: "column_count_mismatch",
                    message: "VCF data line column count does not match `#CHROM` header",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }
            if !is_valid_chrom(chrom) {
                return Err(Error::MalformedInput {
                    kind: "invalid_chrom",
                    message: "VCF CHROM must be non-empty printable ASCII without whitespace",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }
            if parse_u64_positive(pos_raw).is_none() {
                return Err(Error::MalformedInput {
                    kind: "invalid_pos",
                    message: "VCF POS must be a positive integer (>= 1)",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }
            if !is_valid_chrom(ref_col) {
                return Err(Error::MalformedInput {
                    kind: "invalid_ref",
                    message: "VCF REF must be non-empty printable ASCII without whitespace",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }
            if !is_valid_chrom(alt_col) {
                return Err(Error::MalformedInput {
                    kind: "invalid_alt",
                    message: "VCF ALT must be non-empty printable ASCII without whitespace",
                    line: Some(line_no),
                    record: Some(rec_idx),
                });
            }

            if rec_idx >= limits.max_records as u64 {
                return Err(Error::TooManyRecords {
                    port: "input",
                    line: line_no,
                    record: rec_idx,
                    limit: limits.max_records,
                });
            }
            report.records_read += 1;

            let chrom_str = std::str::from_utf8(chrom).expect("validated ASCII");
            let suffix = &line[chrom.len()..];
            emit_rewritten_record(
                chrom_str,
                suffix,
                line,
                aliases,
                config.unmapped_policy,
                line_no,
                rec_idx,
                out,
                report,
            )
        }
    }
}

fn validate_vcf_column_header(line: &[u8], line_no: u64) -> Result<usize, Error> {
    let cols: Vec<&[u8]> = line.split(|&b| b == b'\t').collect();
    if cols.len() < VCF_FIXED_HEADER_COLS.len() {
        return Err(Error::MalformedInput {
            kind: "invalid_header",
            message: "VCF `#CHROM` header must declare at least 8 mandatory columns",
            line: Some(line_no),
            record: None,
        });
    }
    for (idx, expected) in VCF_FIXED_HEADER_COLS.iter().enumerate() {
        if cols[idx] != *expected {
            return Err(Error::MalformedInput {
                kind: "invalid_header",
                message: "VCF `#CHROM` header columns do not match VCF 4.x specification",
                line: Some(line_no),
                record: None,
            });
        }
    }
    if cols.len() == 8 {
        return Ok(8);
    }
    if cols[8] != b"FORMAT" {
        return Err(Error::MalformedInput {
            kind: "invalid_header",
            message: "VCF header column 9 must be `FORMAT` when sample columns are present",
            line: Some(line_no),
            record: None,
        });
    }
    for &sample in &cols[9..] {
        if sample.is_empty() {
            return Err(Error::MalformedInput {
                kind: "invalid_header",
                message: "VCF header contains an empty sample column name",
                line: Some(line_no),
                record: None,
            });
        }
        let s = std::str::from_utf8(sample).map_err(|_| Error::MalformedInput {
            kind: "invalid_header",
            message: "VCF header sample name must be valid UTF-8",
            line: Some(line_no),
            record: None,
        })?;
        if s.chars().any(char::is_control) {
            return Err(Error::MalformedInput {
                kind: "invalid_header",
                message: "VCF header sample name must not contain control characters",
                line: Some(line_no),
                record: None,
            });
        }
    }
    Ok(cols.len())
}

fn rewrite_vcf_contig_header(
    line: &[u8],
    aliases: &HashMap<String, String>,
    policy: UnmappedPolicy,
    out: &mut OutputBuffer,
    report: &mut Report,
) -> Result<(), Error> {
    if let Some((id_start, id_end)) = find_vcf_contig_id_span(line) {
        let id_bytes = &line[id_start..id_end];
        if let Ok(id_str) = std::str::from_utf8(id_bytes) {
            if let Some(new_id) = aliases.get(id_str) {
                report.header_contigs_rewritten += 1;
                return out.push_replaced_span(line, id_start, id_end, new_id.as_bytes());
            }
        }
        if policy == UnmappedPolicy::Drop {
            report.header_contigs_dropped += 1;
            return Ok(());
        }
    }
    out.push_line(line)
}

/// Locate the byte range `[start, end)` of the value in a top-level `ID=<val>`
/// entry inside `##contig=<...>`, respecting double-quoted values.
fn find_vcf_contig_id_span(line: &[u8]) -> Option<(usize, usize)> {
    const PREFIX: &[u8] = b"##contig=<";
    if !line.starts_with(PREFIX) || !line.ends_with(b">") {
        return None;
    }
    let base = PREFIX.len();
    let inner = &line[base..line.len() - 1];
    let mut seg_start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;

    for i in 0..=inner.len() {
        let at_end = i == inner.len();
        let is_sep = if at_end {
            true
        } else {
            let b = inner[i];
            if in_quotes {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_quotes = false;
                }
                false
            } else if b == b'"' {
                in_quotes = true;
                false
            } else {
                b == b','
            }
        };

        if is_sep {
            let seg = &inner[seg_start..i];
            if let Some(eq_pos) = seg.iter().position(|&b| b == b'=') {
                if &seg[..eq_pos] == b"ID" {
                    let val_start = base + seg_start + eq_pos + 1;
                    let val_end = base + i;
                    if val_start < val_end {
                        return Some((val_start, val_end));
                    }
                    return None;
                }
            }
            seg_start = i + 1;
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn process_gff_line(
    reached_fasta: &mut bool,
    line: &[u8],
    line_no: u64,
    aliases: &HashMap<String, String>,
    config: &Config,
    limits: &Limits,
    out: &mut OutputBuffer,
    report: &mut Report,
) -> Result<(), Error> {
    if line.is_empty() {
        return out.push_line(line);
    }
    // Match `moonwater-gffio`: stop feature parsing cleanly at `##FASTA` (EOF)
    // without emitting stale, un-renamed trailing FASTA headers.
    if line == b"##FASTA" {
        *reached_fasta = true;
        return Ok(());
    }
    if line.starts_with(b"#") {
        return rewrite_gff_directive(line, aliases, config.unmapped_policy, out, report);
    }

    let rec_idx = report.records_read;
    let mut cols: [&[u8]; 9] = [b""; 9];
    let mut count = 0usize;
    for field in line.split(|&b| b == b'\t') {
        if count < 9 {
            cols[count] = field;
        }
        count += 1;
    }
    if count < 9 {
        return Err(Error::MalformedInput {
            kind: "too_few_fields",
            message: "GFF data line must have exactly 9 tab-separated columns",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }
    if count > 9 {
        return Err(Error::MalformedInput {
            kind: "too_many_fields",
            message: "GFF data line must have exactly 9 tab-separated columns",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }

    if !is_valid_chrom(cols[0]) {
        return Err(Error::MalformedInput {
            kind: "invalid_seqid",
            message: "GFF seqid must be non-empty printable ASCII without whitespace",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }
    if cols[1].is_empty()
        || cols[2].is_empty()
        || cols[5].is_empty()
        || cols[6].is_empty()
        || cols[7].is_empty()
        || cols[8].is_empty()
    {
        return Err(Error::MalformedInput {
            kind: "invalid_gff_field",
            message: "GFF columns must be non-empty (use `.` for missing values)",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }

    let start = parse_u64_strict(cols[3]).ok_or(Error::MalformedInput {
        kind: "invalid_start",
        message: "GFF start coordinate must be an unsigned integer",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;
    let end = parse_u64_strict(cols[4]).ok_or(Error::MalformedInput {
        kind: "invalid_end",
        message: "GFF end coordinate must be an unsigned integer",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;
    if start == 0 || start > end {
        return Err(Error::MalformedInput {
            kind: "invalid_interval",
            message: "GFF interval must satisfy 1-based closed 1 <= start <= end",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }

    if rec_idx >= limits.max_records as u64 {
        return Err(Error::TooManyRecords {
            port: "input",
            line: line_no,
            record: rec_idx,
            limit: limits.max_records,
        });
    }
    report.records_read += 1;

    let seqid = std::str::from_utf8(cols[0]).expect("validated ASCII");
    let suffix = &line[cols[0].len()..];
    emit_rewritten_record(
        seqid,
        suffix,
        line,
        aliases,
        config.unmapped_policy,
        line_no,
        rec_idx,
        out,
        report,
    )
}

fn rewrite_gff_directive(
    line: &[u8],
    aliases: &HashMap<String, String>,
    policy: UnmappedPolicy,
    out: &mut OutputBuffer,
    report: &mut Report,
) -> Result<(), Error> {
    const PREFIX: &[u8] = b"##sequence-region";
    if line.starts_with(PREFIX) && matches!(line.get(PREFIX.len()), Some(&b' ') | Some(&b'\t')) {
        let mut pos = PREFIX.len();
        while pos < line.len() && (line[pos] == b' ' || line[pos] == b'\t') {
            pos += 1;
        }
        let tok_start = pos;
        while pos < line.len() && line[pos] != b' ' && line[pos] != b'\t' {
            pos += 1;
        }
        let tok_end = pos;
        if tok_start < tok_end {
            let old_bytes = &line[tok_start..tok_end];
            if let Ok(old_str) = std::str::from_utf8(old_bytes) {
                if let Some(new_id) = aliases.get(old_str) {
                    report.header_contigs_rewritten += 1;
                    return out.push_replaced_span(line, tok_start, tok_end, new_id.as_bytes());
                }
            }
            if policy == UnmappedPolicy::Drop {
                report.header_contigs_dropped += 1;
                return Ok(());
            }
        }
    }
    out.push_line(line)
}

#[allow(clippy::too_many_arguments)]
fn process_chrom_sizes_line(
    seen_output_chroms: &mut HashSet<String>,
    line: &[u8],
    line_no: u64,
    aliases: &HashMap<String, String>,
    config: &Config,
    limits: &Limits,
    out: &mut OutputBuffer,
    report: &mut Report,
) -> Result<(), Error> {
    if line.is_empty() || line.starts_with(b"#") {
        return Ok(());
    }

    let rec_idx = report.records_read;
    let mut fields = line.split(|&b| b == b'\t');
    let chrom = fields.next().ok_or(Error::MalformedInput {
        kind: "too_few_fields",
        message: "chrom_sizes line must have at least 2 tab-separated fields",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;
    let size_raw = fields.next().ok_or(Error::MalformedInput {
        kind: "too_few_fields",
        message: "chrom_sizes line must have at least 2 tab-separated fields",
        line: Some(line_no),
        record: Some(rec_idx),
    })?;

    if !is_valid_chrom(chrom) {
        return Err(Error::MalformedInput {
            kind: "invalid_chrom",
            message: "chromosome name must be non-empty printable ASCII without whitespace",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }
    if parse_u64_positive(size_raw).is_none() {
        return Err(Error::MalformedInput {
            kind: "invalid_size",
            message: "chromosome length must be a positive unsigned integer (>= 1)",
            line: Some(line_no),
            record: Some(rec_idx),
        });
    }

    if rec_idx >= limits.max_records as u64 {
        return Err(Error::TooManyRecords {
            port: "input",
            line: line_no,
            record: rec_idx,
            limit: limits.max_records,
        });
    }
    report.records_read += 1;

    let chrom_str = std::str::from_utf8(chrom).expect("validated ASCII");
    let suffix = &line[chrom.len()..];
    let target_chrom: &str = if let Some(mapped) = aliases.get(chrom_str) {
        report.records_renamed += 1;
        mapped.as_str()
    } else {
        match config.unmapped_policy {
            UnmappedPolicy::Reject => {
                return Err(Error::UnmappedChrom {
                    line: line_no,
                    record: rec_idx,
                });
            }
            UnmappedPolicy::Keep => {
                report.records_kept_unmapped += 1;
                chrom_str
            }
            UnmappedPolicy::Drop => {
                report.records_dropped += 1;
                return Ok(());
            }
        }
    };

    if !seen_output_chroms.insert(target_chrom.to_string()) {
        return Err(Error::DuplicateOutputChrom {
            line: line_no,
            record: rec_idx,
        });
    }

    out.push_two_parts(target_chrom.as_bytes(), suffix)
}

#[allow(clippy::too_many_arguments)]
fn emit_rewritten_record(
    chrom: &str,
    suffix: &[u8],
    original_line: &[u8],
    aliases: &HashMap<String, String>,
    policy: UnmappedPolicy,
    line_no: u64,
    rec_idx: u64,
    out: &mut OutputBuffer,
    report: &mut Report,
) -> Result<(), Error> {
    if let Some(mapped) = aliases.get(chrom) {
        report.records_renamed += 1;
        out.push_two_parts(mapped.as_bytes(), suffix)
    } else {
        match policy {
            UnmappedPolicy::Reject => Err(Error::UnmappedChrom {
                line: line_no,
                record: rec_idx,
            }),
            UnmappedPolicy::Keep => {
                report.records_kept_unmapped += 1;
                out.push_line(original_line)
            }
            UnmappedPolicy::Drop => {
                report.records_dropped += 1;
                Ok(())
            }
        }
    }
}

fn is_bed_comment_or_header(line: &[u8]) -> bool {
    line.starts_with(b"#")
        || line == b"track"
        || line.starts_with(b"track ")
        || line.starts_with(b"track\t")
        || line == b"browser"
        || line.starts_with(b"browser ")
        || line.starts_with(b"browser\t")
}

fn is_valid_chrom(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&b| (0x21..=0x7E).contains(&b))
}

fn parse_u64_strict(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut val: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(val)
}

fn parse_u64_positive(bytes: &[u8]) -> Option<u64> {
    let v = parse_u64_strict(bytes)?;
    (v > 0).then_some(v)
}

fn looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip / BGZF
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

struct OutputBuffer {
    buf: Vec<u8>,
    total_bytes: usize,
    max_bytes: usize,
}

impl OutputBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            total_bytes: 0,
            max_bytes,
        }
    }

    fn reserve_checked(&mut self, additional: usize) -> Result<(), Error> {
        let new_len = self
            .total_bytes
            .checked_add(additional)
            .ok_or(Error::OutputTooLarge {
                limit: self.max_bytes,
            })?;
        if new_len > self.max_bytes {
            return Err(Error::OutputTooLarge {
                limit: self.max_bytes,
            });
        }
        self.total_bytes = new_len;
        Ok(())
    }

    fn drain_into(&mut self, dst: &mut Vec<u8>) {
        if !self.buf.is_empty() {
            dst.extend_from_slice(&self.buf);
            self.buf.clear();
        }
    }

    fn push_line(&mut self, line: &[u8]) -> Result<(), Error> {
        let add = line.len().checked_add(1).ok_or(Error::OutputTooLarge {
            limit: self.max_bytes,
        })?;
        self.reserve_checked(add)?;
        self.buf.extend_from_slice(line);
        self.buf.push(b'\n');
        Ok(())
    }

    fn push_two_parts(&mut self, head: &[u8], tail: &[u8]) -> Result<(), Error> {
        let add = head
            .len()
            .checked_add(tail.len())
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::OutputTooLarge {
                limit: self.max_bytes,
            })?;
        self.reserve_checked(add)?;
        self.buf.extend_from_slice(head);
        self.buf.extend_from_slice(tail);
        self.buf.push(b'\n');
        Ok(())
    }

    fn push_replaced_span(
        &mut self,
        line: &[u8],
        start: usize,
        end: usize,
        replacement: &[u8],
    ) -> Result<(), Error> {
        let add = start
            .checked_add(replacement.len())
            .and_then(|n| n.checked_add(line.len() - end))
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::OutputTooLarge {
                limit: self.max_bytes,
            })?;
        self.reserve_checked(add)?;
        self.buf.extend_from_slice(&line[..start]);
        self.buf.extend_from_slice(replacement);
        self.buf.extend_from_slice(&line[end..]);
        self.buf.push(b'\n');
        Ok(())
    }
}

struct BoundedLineReader<R> {
    inner: R,
    port: &'static str,
    max_line_bytes: usize,
    max_input_bytes: usize,
    bytes_read: usize,
    prefix: [u8; MAGIC_LEN],
    prefix_pos: usize,
    prefix_len: usize,
    line_number: u64,
}

impl<R: BufRead> BoundedLineReader<R> {
    fn new(inner: R, port: &'static str, limits: &Limits) -> Self {
        Self {
            inner,
            port,
            max_line_bytes: limits.max_line_bytes,
            max_input_bytes: limits.max_input_bytes,
            bytes_read: 0,
            prefix: [0u8; MAGIC_LEN],
            prefix_pos: 0,
            prefix_len: 0,
            line_number: 0,
        }
    }

    fn check_leading_magic(&mut self) -> Result<(), Error> {
        while self.prefix_len < MAGIC_LEN {
            let buf = fill(&mut self.inner).map_err(Error::Io)?;
            if buf.is_empty() {
                break;
            }
            let take = buf.len().min(MAGIC_LEN - self.prefix_len);
            add_bytes_checked(&mut self.bytes_read, self.max_input_bytes, self.port, take)?;
            self.prefix[self.prefix_len..self.prefix_len + take].copy_from_slice(&buf[..take]);
            self.inner.consume(take);
            self.prefix_len += take;
        }
        if looks_compressed(&self.prefix[..self.prefix_len]) {
            return Err(Error::CompressedInput { port: self.port });
        }
        Ok(())
    }

    fn read_line(&mut self, out: &mut Vec<u8>) -> Result<bool, Error> {
        out.clear();
        let mut any = false;
        let cap = self.max_line_bytes;

        if self.prefix_pos < self.prefix_len {
            any = true;
            let slice = &self.prefix[self.prefix_pos..self.prefix_len];
            let newline = slice.iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(slice.len());
            if take > cap {
                self.line_number += 1;
                return Err(Error::LineTooLong {
                    port: self.port,
                    line: self.line_number,
                    limit: cap,
                });
            }
            out.extend_from_slice(&slice[..take]);
            match newline {
                Some(i) => {
                    self.prefix_pos += i + 1;
                    strip_trailing_cr(out);
                    self.line_number += 1;
                    return Ok(true);
                }
                None => {
                    self.prefix_pos = self.prefix_len;
                }
            }
        }

        loop {
            let buf = fill(&mut self.inner).map_err(Error::Io)?;
            if buf.is_empty() {
                if !any {
                    return Ok(false);
                }
                break;
            }
            any = true;
            let newline = buf.iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(buf.len());
            let consume_len = match newline {
                Some(i) => i + 1,
                None => take,
            };
            add_bytes_checked(
                &mut self.bytes_read,
                self.max_input_bytes,
                self.port,
                consume_len,
            )?;
            let new_len = out.len().checked_add(take).ok_or_else(|| {
                self.line_number += 1;
                Error::LineTooLong {
                    port: self.port,
                    line: self.line_number,
                    limit: cap,
                }
            })?;
            if new_len > cap {
                self.line_number += 1;
                return Err(Error::LineTooLong {
                    port: self.port,
                    line: self.line_number,
                    limit: cap,
                });
            }
            out.extend_from_slice(&buf[..take]);
            self.inner.consume(consume_len);
            if newline.is_some() {
                break;
            }
        }

        strip_trailing_cr(out);
        self.line_number += 1;
        Ok(true)
    }
}

fn add_bytes_checked(
    bytes_read: &mut usize,
    max_input_bytes: usize,
    port: &'static str,
    n: usize,
) -> Result<(), Error> {
    let new_total = bytes_read.checked_add(n).ok_or(Error::InputTooLarge {
        port,
        limit: max_input_bytes,
    })?;
    if new_total > max_input_bytes {
        return Err(Error::InputTooLarge {
            port,
            limit: max_input_bytes,
        });
    }
    *bytes_read = new_total;
    Ok(())
}

fn strip_trailing_cr(buf: &mut Vec<u8>) {
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
}

fn fill<R: BufRead>(r: &mut R) -> io::Result<&[u8]> {
    let len = loop {
        match r.fill_buf() {
            Ok(buf) => break buf.len(),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    };
    if len == 0 {
        return Ok(&[]);
    }
    r.fill_buf()
}

// ---------------------------------------------------------------------------
// Minimal strict JSON string/object parser for `Config` (zero dependencies)
// ---------------------------------------------------------------------------

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a [u8]) -> Self {
        Self { src, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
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

    fn expect_byte(&mut self, expected: u8, msg: &str) -> Result<(), Error> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::InvalidConfig(msg.to_string()))
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"', "expected JSON string")?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self
                        .peek()
                        .ok_or_else(|| Error::InvalidConfig("unterminated JSON escape".into()))?;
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
                            let cp = self.parse_hex4()?;
                            let ch = char::from_u32(u32::from(cp)).ok_or_else(|| {
                                Error::InvalidConfig("unsupported JSON unicode escape".into())
                            })?;
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "invalid escape sequence in config JSON".into(),
                            ));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config JSON string".into(),
                    ));
                }
                first => {
                    let start = self.pos - 1;
                    let width = utf8_char_width(first).ok_or_else(|| {
                        Error::InvalidConfig("invalid UTF-8 in config JSON string".into())
                    })?;
                    let end = start + width;
                    if end > self.src.len() {
                        return Err(Error::InvalidConfig(
                            "truncated UTF-8 sequence in config JSON".into(),
                        ));
                    }
                    let s = std::str::from_utf8(&self.src[start..end]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in config JSON string".into())
                    })?;
                    out.push_str(s);
                    self.pos = end;
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated JSON string in config".into(),
        ))
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        if self.pos + 4 > self.src.len() {
            return Err(Error::InvalidConfig(
                "truncated \\u escape in config JSON".into(),
            ));
        }
        let mut val: u16 = 0;
        for &b in &self.src[self.pos..self.pos + 4] {
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => {
                    return Err(Error::InvalidConfig(
                        "invalid hex digit in \\u escape".into(),
                    ));
                }
            };
            val = (val << 4) | digit;
        }
        self.pos += 4;
        Ok(val)
    }
}

fn utf8_char_width(first: u8) -> Option<usize> {
    if first < 0x80 {
        Some(1)
    } else if (first & 0xE0) == 0xC0 {
        Some(2)
    } else if (first & 0xF0) == 0xE0 {
        Some(3)
    } else if (first & 0xF8) == 0xF0 {
        Some(4)
    } else {
        None
    }
}
